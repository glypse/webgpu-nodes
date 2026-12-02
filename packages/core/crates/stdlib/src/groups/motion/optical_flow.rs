//! Pyramidal Lucas-Kanade optical flow. Flow textures are rgba32float: the
//! vector in rg (UV units, y up), the confidence in b.

use shader_graph::passes::TextureFormat;
use shader_graph::types::{InputValue, WgslType};
use shader_graph::zones::DEFAULT_MAX_ITERATIONS;

use super::{LUMA, op1, op2, op3, sample_clamped, vec_of};
use crate::builder::{
    Frame, GroupBuilder, GroupSpec, Input, Operand, Output, Ref, RenderItem, RenderOptions,
    RepeatBody, RepeatItem, Size,
};
use crate::groups::helpers::{compare, resolution, uv};

pub const SAMPLE_CUBIC: &str = "std-sample-cubic";
pub const LUCAS_KANADE_STEP: &str = "std-lucas-kanade-step";

/// The most taps on either side of a window's centre that a repeat zone's iterations can run.
const MAX_REACH: f64 = ((DEFAULT_MAX_ITERATIONS - 1) / 2) as f64;

/// A window whose determinant is under this fraction of its trace squared has
/// texture along one direction only, or none: it can't tell its motion. A
/// fraction, as the sums shrink with the square of the image's contrast.
const MIN_CONDITION: f64 = 1e-5;

/// Added to luma before its logarithm, so black's isn't infinite. The less,
/// the more of a change of exposure is the same offset everywhere, and the more
/// the noise of dark areas counts.
const LOG_OFFSET: f64 = 0.02;

/// The most a step moves a pixel, in pixels of its level.
const MAX_STEP: f64 = 1.0;

/// Scales luma so the products of its gradients keep their precision in half floats.
const GAIN: f64 = 4.0;

/// A texture's colour at `uv` and mip `level`, by Catmull-Rom cubic
/// interpolation of the 4x4 texels around it, edges clamped. Unlike bilinear
/// reads it doesn't flatten curvature, which biases small shifts.
fn sample_cubic_body(g: &GroupBuilder<'_>) {
    let texture = g.input("texture", Input::new(WgslType::Texture).label("Texture"));
    let at = g.input(
        "uv",
        Input::new(WgslType::Vec2f)
            .label("UV")
            .default(InputValue::vector(&[0.5, 0.5])),
    );
    let level = g.input(
        "level",
        Input::new(WgslType::I32).label("Level").default(0).min(0.0),
    );
    let size = g.op("texture-size", (texture, level)).out("size");
    let size_split = g.op("separate-vector", size);
    let (width, height) = (size_split.out("x"), size_split.out("y"));
    let uv_split = g.op("separate-vector", at);
    let (u, v) = (uv_split.out("x"), uv_split.out("y"));
    // Texel coordinates, rows down, with texel centres at whole numbers.
    let u_texels = op2(g, "mul", u, width);
    let px = op2(g, "sub", u_texels, 0.5);
    let flipped = op2(g, "sub", 1.0, v);
    let v_texels = op2(g, "mul", flipped, height);
    let py = op2(g, "sub", v_texels, 0.5);
    let base_x = op1(g, "floor", px);
    let base_y = op1(g, "floor", py);

    let weights = |t: Ref| -> [Ref; 4] {
        let t2 = op2(g, "mul", t, t);
        let t3 = op2(g, "mul", t2, t);
        let half = |a: Ref, b: Ref, c: Ref, extra: f64| -> Ref {
            let a_term = op2(g, "mul", a, t3);
            let b_term = op2(g, "mul", b, t2);
            let c_term = op2(g, "mul", c, t);
            let low = op2(g, "add", a_term, b_term);
            let high = op2(g, "add", c_term, extra);
            op2(g, "add", low, high)
        };
        let coefficients = [
            (-0.5, 1.0, -0.5, 0.0),
            (1.5, -2.5, 0.0, 1.0),
            (-1.5, 2.0, 0.5, 0.0),
            (0.5, -0.5, 0.0, 0.0),
        ];
        coefficients.map(|(a, b, c, extra)| {
            let a = g.constant(WgslType::F32, a).first();
            let b = g.constant(WgslType::F32, b).first();
            let c = g.constant(WgslType::F32, c).first();
            half(a, b, c, extra)
        })
    };
    let wx = weights(op2(g, "sub", px, base_x));
    let wy = weights(op2(g, "sub", py, base_y));
    let mip = op1(g, "to-float", level);
    let total = |terms: &[Ref]| -> Ref {
        let mut sum = terms[0];
        for term in &terms[1..] {
            sum = op2(g, "add", sum, *term);
        }
        sum
    };
    let mut rows = Vec::new();
    for (j, weight_y) in wy.iter().enumerate() {
        let below = op2(g, "add", base_y, j as f64 - 1.0);
        let centred = op2(g, "add", below, 0.5);
        let ty = op2(g, "div", centred, height);
        let mut taps = Vec::new();
        for (k, weight_x) in wx.iter().enumerate() {
            let left = op2(g, "add", base_x, k as f64 - 1.0);
            let centred_x = op2(g, "add", left, 0.5);
            let tx = op2(g, "div", centred_x, width);
            let flipped_ty = op2(g, "sub", 1.0, ty);
            let point = vec_of(g, WgslType::Vec2f, (tx, flipped_ty));
            let sampled = sample_clamped(g, texture, point, mip);
            taps.push(op2(g, "mul", sampled, *weight_x));
        }
        let row = total(&taps);
        rows.push(op2(g, "mul", row, *weight_y));
    }
    let sum = total(&rows);
    g.output("color", sum, Output::inferred().label("Color"));
}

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
    // window can't see would grow with every iteration.
    let start = |base: Ref| -> Ref {
        let at = |x: f64, y: f64| -> Ref {
            let offset = g
                .constant(WgslType::Vec2i, InputValue::vector(&[x, y]))
                .first();
            let texel = texel_at(flow, base, offset);
            let split = g.op("separate-vector", texel);
            vec_of(g, WgslType::Vec2f, (split.out("x"), split.out("y")))
        };
        // A binomial 3x3: what changes from one pixel to the next is smoothed away entirely.
        let row = |y: f64| -> Ref {
            let left = at(-1.0, y);
            let right = at(1.0, y);
            let pair = op2(g, "add", left, right);
            let centre = at(0.0, y);
            let doubled = op2(g, "mul", centre, 2.0);
            op2(g, "add", pair, doubled)
        };
        let above = row(-1.0);
        let below = row(1.0);
        let outer = op2(g, "add", above, below);
        let middle = row(0.0);
        let weighted = op2(g, "mul", middle, 2.0);
        let total = op2(g, "add", outer, weighted);
        op2(g, "div", total, 16.0)
    };

    let products = g.frame(
        Frame::new("Products").note(
            "The gradients of the previous frame moved by the flow so far, averaged with\nthe current frame's, and the products the window sums. The residual reads the moved\nframe by cubic interpolation. Every pass of a level is the flow's size, its texel one over that size.",
        ),
        || {
            let (at, texel) = per_pass();
            let texel_split = g.op("separate-vector", texel);
            let (step_x, step_y) = (texel_split.out("x"), texel_split.out("y"));
            let base = pixel();
            let scaled = |colour: Ref| -> Ref {
                let split = g.op("separate-vector", colour);
                op2(g, "mul", split.out("x"), GAIN)
            };
            let luma_at = |texture: Ref, point: Ref| -> Ref {
                let colour = sample_clamped(g, texture, point, mip);
                scaled(colour)
            };
            let here = start(base);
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

            let gx_sq = op2(g, "mul", gx, gx);
            let gx_gy = op2(g, "mul", gx, gy);
            let gy_sq = op2(g, "mul", gy, gy);
            let a = vec_of(g, WgslType::Vec4f, (gx_sq, gx_gy, gy_sq, dt));
            let gx_dt = op2(g, "mul", gx, dt);
            let gy_dt = op2(g, "mul", gy, dt);
            let b = vec_of(g, WgslType::Vec4f, (gx_dt, gy_dt, gx, gy));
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

    // A tent of `window` pixels along one axis: taps a pixel apart, read at their own
    // texels. A box would turn some frequencies of the flow's errors around, which
    // iterating then amplifies. A window past what a repeat zone can run is cut to it.
    let window_mean = |a_in: Ref, b_in: Ref, horizontal: bool| -> (Ref, Ref) {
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
                let offset = if horizontal {
                    vec_of(g, WgslType::Vec2i, (step, 0.0))
                } else {
                    vec_of(g, WgslType::Vec2i, (0.0, step))
                };
                let weight = {
                    let radius_plus = op2(g, "add", radius, 1.0);
                    let distance = op1(g, "abs", k);
                    let difference = op2(g, "sub", radius_plus, distance);
                    op2(g, "max", difference, 0.0)
                };
                let a_sample = texel_at(a_in, base, offset);
                let a_weighted = op2(g, "mul", a_sample, weight);
                let a_next = op2(g, "add", body.state("a"), a_weighted);
                let b_sample = texel_at(b_in, base, offset);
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
            let (a, b) = window_mean(products.0, products.1, true);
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

    let solved = g.frame(
        Frame::new("Solve").note(
            "(Σ∇∇ᵀ) d = -Σ∇·It for the step d in pixels, y up, about the window's means, so\nan offset of brightness counts for nothing. Damping keeps the flow where there's less\ntexture than noise. Confidence is the smaller eigenvalue.",
        ),
        || {
            let (_, texel) = per_pass();
            let base = pixel();
            let (sum_a, sum_b) = window_mean(across.0, across.1, false);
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
            let start_here = start(base);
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
                vec![RenderItem::new("flow", value).format(TextureFormat::Rgba32Float)],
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

fn optical_flow_body(g: &GroupBuilder<'_>) {
    let current = g.input("current", Input::new(WgslType::Texture).label("Current"));
    let previous = g.input("previous", Input::new(WgslType::Texture).label("Previous"));
    let guess = g.input("guess", Input::new(WgslType::Texture).label("Guess"));
    let levels = g.input(
        "levels",
        Input::new(WgslType::I32)
            .label("Levels")
            .default(6)
            .min(1.0),
    );
    let iterations = g.input(
        "iterations",
        Input::new(WgslType::I32)
            .label("Iterations")
            .default(1)
            .min(0.0),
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

    // A change of exposure adds the same to the logarithm everywhere.
    let log_luma = |frame: Ref| -> Ref {
        let colour = sample_clamped(g, frame, uv(g), 0);
        let split = g.op("separate-vector", colour);
        let rgb = vec_of(
            g,
            WgslType::Vec3f,
            (split.out("x"), split.out("y"), split.out("z")),
        );
        let value = g.call(LUMA).input("rgb", rgb).add().out("luma");
        let clamped = op2(g, "max", value, 0.0);
        let offset = op2(g, "add", clamped, LOG_OFFSET);
        op1(g, "log", offset)
    };
    // Level L of the mip chain is pyramid level L.
    let pyramid = |frame: Ref| -> Ref {
        let value = log_luma(frame);
        g.render_texture(
            vec![
                RenderItem::new("luma", value)
                    .ty(WgslType::F32)
                    .format(TextureFormat::R16Float),
            ],
            RenderOptions {
                like: Some(frame.into()),
                mips: true,
                ..Default::default()
            },
        )
        .get("luma")
    };
    let (current_luma, previous_luma) = g.frame(
        Frame::new("Pyramids").note("The logarithm of both frames' luma, each with its mip chain."),
        || {
            let current_luma = pyramid(current);
            let previous_luma = pyramid(previous);
            (current_luma, previous_luma)
        },
    );
    // Asking for more levels than the mip chain has uses the chain's.
    let chain = g.op("texture-size", (current_luma, 0)).out("levels");
    let capped = op2(g, "min", levels, chain);
    let count = op2(g, "max", capped, 1.0);
    let level_of = |iteration: Ref| -> Ref {
        let top = op2(g, "sub", count, 1.0);
        op2(g, "sub", top, iteration)
    };
    let scale_of = |level: Ref| -> Ref {
        let float = op1(g, "to-float", level);
        let negated = op1(g, "negate", float);
        op2(g, "pow", 2.0, negated)
    };
    let outer_size = |iteration: Ref| -> Size {
        let level = level_of(iteration);
        Size::Scale {
            scale: scale_of(level).into(),
            like: Some(current.into()),
        }
    };

    let flow = g
        .repeat_passes(
            count,
            vec![
                RepeatItem::new("flow", WgslType::Texture, guess)
                    .format(TextureFormat::Rgba32Float)
                    .size_by(&outer_size),
            ],
            |outer: &RepeatBody<'_>| {
                let level = level_of(outer.iteration());
                let inner_size = Size::Scale {
                    scale: scale_of(level).into(),
                    like: Some(current.into()),
                };
                let refined = g.repeat_passes(
                    iterations,
                    vec![
                        RepeatItem::new("flow", WgslType::Texture, outer.state("flow"))
                            .format(TextureFormat::Rgba32Float)
                            .size(inner_size),
                    ],
                    |inner: &RepeatBody<'_>| {
                        let next = g
                            .call(LUCAS_KANADE_STEP)
                            .input("previous", previous_luma)
                            .input("current", current_luma)
                            .input("flow", inner.state("flow"))
                            .input("level", level)
                            .input("window", window)
                            .input("damping", damping)
                            .add()
                            .out("flow");
                        inner.set("flow", next);
                    },
                );
                outer.set("flow", refined.get("flow"));
            },
        )
        .get("flow");
    g.output("flow", flow, Output::inferred().label("Flow"));
    let colour = sample_clamped(g, flow, uv(g), 0);
    let split = g.op("separate-vector", colour);
    g.output(
        "confidence",
        split.out("z"),
        Output::inferred().label("Confidence"),
    );
}

pub fn all() -> Vec<GroupSpec> {
    vec![
        GroupSpec::new(
            SAMPLE_CUBIC,
            "Sample Cubic",
            "texture",
            &["texture", "uv", "level"],
            &["color"],
            sample_cubic_body,
        )
        .aliases(&["Bicubic", "Catmull-Rom", "Cubic Interpolation"])
        .helper(&["Motion"]),
        GroupSpec::new(
            LUCAS_KANADE_STEP,
            "Lucas-Kanade Step",
            "texture",
            &["previous", "current", "flow", "level", "window", "damping"],
            &["flow"],
            lucas_kanade_step_body,
        )
        .helper(&["Motion"]),
        GroupSpec::new(
            "std-optical-flow",
            "Optical Flow",
            "texture",
            &[
                "current",
                "previous",
                "guess",
                "levels",
                "iterations",
                "window",
                "damping",
            ],
            &["flow", "confidence"],
            optical_flow_body,
        )
        .aliases(&[
            "Motion Estimation",
            "Motion Vectors",
            "Lucas Kanade",
            "Pyramidal Lucas Kanade",
            "Velocity",
        ])
        .section(&["Motion"]),
    ]
}
