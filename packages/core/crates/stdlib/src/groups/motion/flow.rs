//! Drawing flow textures: a colour wheel for directions, and arrows on a grid.

use std::f64::consts::PI;

use shader_graph::types::WgslType;

use super::{op1, op2, op3, sample_clamped, vec_of};
use crate::builder::{Frame, GroupBuilder, GroupSpec, Input, Output, Ref, RepeatBody, RepeatItem};
use crate::groups::color::COLOR;
use crate::groups::helpers::{clamp_range, compare, resolution, uv};
use crate::groups::noise::LATTICE_NEIGHBOR;

pub const FLOW_WHEEL: &str = "std-flow-wheel";

/// Angle (radians) of an arrow head's barbs from the shaft, and their length in thicknesses.
const BARB_ANGLE: f64 = 0.5;
const BARB_LENGTH: f64 = 4.0;
/// Shorter motion than this (in height units) draws no arrow.
const MIN_ARROW: f64 = 1e-6;

/// Direction and size as a colour: hue from the angle (0 is rightwards, turning
/// counterclockwise), saturation from the length over `max`, white at rest.
/// `vector` is in fractions of the height.
fn flow_wheel_body(g: &GroupBuilder<'_>) {
    let vector = g.input("vector", Input::new(WgslType::Vec2f).label("Vector"));
    let max = g.input(
        "max",
        Input::new(WgslType::F32).label("Max").default(0.1).min(0.0),
    );
    let split = g.op("separate-vector", vector);
    let (x, y) = (split.out("x"), split.out("y"));
    let length = op1(g, "length", vector);
    // atan2 of (0, 0) is undefined; a zero vector's hue doesn't matter, its saturation is 0.
    let is_zero = compare(g, length, 0.0, "<=");
    let offset = op3(g, "switch", is_zero, 0.0, 1.0);
    let shifted = op2(g, "add", x, offset);
    let angle = op2(g, "atan2", y, shifted);
    let turns = op2(g, "div", angle, 2.0 * PI);
    let hue = op1(g, "fract", turns);
    // Clamping a zero max to a tiny one keeps the division finite.
    let safe_max = op2(g, "max", max, 1e-9);
    let ratio = op2(g, "div", length, safe_max);
    let saturation = op2(g, "min", ratio, 1.0);
    let rgb = g
        .call(COLOR)
        .input("mode", 1)
        .input("hue", hue)
        .input("saturation", saturation)
        .input("value", 1.0)
        .add()
        .out("color");
    g.output("color", rgb, Output::inferred().label("Color"));
}

/// The canvas in fractions of its height: `aspect` turns UV into those units
/// (`vec2f(aspect, 1)`), `pixel` is one pixel's length in them.
fn height_units(g: &GroupBuilder<'_>) -> (Ref, Ref) {
    let split = g.op("separate-vector", resolution(g));
    let (x, y) = (split.out("x"), split.out("y"));
    let ratio = op2(g, "div", x, y);
    let aspect = vec_of(g, WgslType::Vec2f, (ratio, 1.0));
    let pixel = op2(g, "div", 1.0, y);
    (aspect, pixel)
}

fn flow_to_color_body(g: &GroupBuilder<'_>) {
    let flow = g.input("flow", Input::new(WgslType::Texture).label("Flow"));
    let max = g.input(
        "max",
        Input::new(WgslType::F32).label("Max").default(0.1).min(0.0),
    );
    let (aspect, _) = height_units(g);
    let vector = sample_clamped(g, flow, uv(g), 0);
    let split = g.op("separate-vector", vector);
    let (x, y) = (split.out("x"), split.out("y"));
    let motion = g.frame(
        Frame::new("Motion").note("The vector in fractions of the height, as the other sizes are."),
        || {
            let vector = vec_of(g, WgslType::Vec2f, (x, y));
            op2(g, "mul", vector, aspect)
        },
    );
    let rgb = g
        .call(FLOW_WHEEL)
        .input("vector", motion)
        .input("max", max)
        .add()
        .out("color");
    g.output("color", rgb, Output::inferred().label("Color"));
}

fn flow_legend_body(g: &GroupBuilder<'_>) {
    let (aspect, pixel) = height_units(g);
    // The circle through the middle of the height is the largest, with `max` 0.5.
    let offset = g.frame(
        Frame::new("Offset").note("From the centre, in fractions of the height."),
        || {
            let centred = op2(g, "sub", uv(g), vec_of(g, WgslType::Vec2f, (0.5, 0.5)));
            op2(g, "mul", centred, aspect)
        },
    );
    let rgb = g
        .call(FLOW_WHEEL)
        .input("vector", offset)
        .input("max", 0.5)
        .add()
        .out("color");
    let split = g.op("separate-vector", rgb);
    let (x, y, z) = (split.out("x"), split.out("y"), split.out("z"));
    let distance = op1(g, "length", offset);
    let gap = op2(g, "sub", 0.5, distance);
    let scaled = op2(g, "div", gap, pixel);
    let shifted = op2(g, "add", scaled, 0.5);
    let alpha = clamp_range(g, shifted, 0.0, 1.0);
    let colour = vec_of(g, WgslType::Vec4f, (x, y, z, alpha));
    g.output("color", colour, Output::inferred().label("Color"));
}

fn motion_arrows_body(g: &GroupBuilder<'_>) {
    let colour_input = g.input("color", Input::new(WgslType::Texture).label("Color"));
    let flow = g.input("flow", Input::new(WgslType::Texture).label("Flow"));
    let cell = g.input(
        "cell",
        Input::new(WgslType::F32)
            .label("Cell")
            .default(0.05)
            .min(0.001),
    );
    let scale = g.input(
        "scale",
        Input::new(WgslType::F32)
            .label("Scale")
            .default(1.0)
            .min(0.0),
    );
    let thickness = g.input(
        "thickness",
        Input::new(WgslType::F32)
            .label("Thickness")
            .default(0.004)
            .min(0.0),
    );
    let arrow = g.input(
        "arrow",
        Input::new(WgslType::Vec3f)
            .label("Arrow Color")
            .default(shader_graph::types::InputValue::vector(&[1.0, 1.0, 1.0])),
    );

    let (aspect, pixel) = height_units(g);
    // Positions are in fractions of the height; `point` is this pixel's.
    let point = op2(g, "mul", uv(g), aspect);
    let scaled_point = op2(g, "div", point, cell);
    let cell_of = op1(g, "floor", scaled_point);
    let half_cell = vec_of(g, WgslType::Vec2f, (0.5, 0.5));
    let barb_cos = BARB_ANGLE.cos();
    let barb_sin = BARB_ANGLE.sin();

    // Each pixel looks at the 3×3 cells around its own: an arrow starts at its
    // cell's centre and is at most a cell long (the shaft is clamped), so it can reach into these.
    let coverage = g.repeat(
        9,
        vec![RepeatItem::new("Coverage", WgslType::F32, 0.0)],
        |body: &RepeatBody<'_>| {
            let offset = g
                .call(LATTICE_NEIGHBOR)
                .input("index", body.iteration())
                .input("cell", cell_of)
                .input("radius", 1)
                .add()
                .out("offset");
            let moved = op2(g, "add", cell_of, offset);
            let shifted = op2(g, "add", moved, half_cell);
            let centre = op2(g, "mul", shifted, cell);
            let at = op2(g, "div", centre, aspect);
            let sampled = sample_clamped(g, flow, at, 0);
            let split = g.op("separate-vector", sampled);
            let flow_vector = vec_of(g, WgslType::Vec2f, (split.out("x"), split.out("y")));
            let sized = op2(g, "mul", flow_vector, aspect);
            let scaled = op2(g, "mul", sized, scale);
            // The 3x3 search can't see further than a cell, so a longer arrow would be cut.
            let scaled_length = op1(g, "length", scaled);
            let guarded = op2(g, "max", scaled_length, 1e-12);
            let fit = op2(g, "div", cell, guarded);
            let limit = op2(g, "min", fit, 1.0);
            let shaft = op2(g, "mul", scaled, limit);
            let length = op1(g, "length", shaft);
            let guarded_length = op2(g, "max", length, 1e-12);
            let direction = op2(g, "div", shaft, guarded_length);
            let unit = g.op("separate-vector", direction);
            let (ux, uy) = (unit.out("x"), unit.out("y"));
            let flipped_y = op1(g, "negate", uy);
            let normal = vec_of(g, WgslType::Vec2f, (flipped_y, ux));
            let head = op2(g, "add", centre, shaft);
            let barb_full = op2(g, "mul", thickness, BARB_LENGTH);
            let barb_length = op2(g, "min", barb_full, length);
            let back_scale = op2(g, "mul", barb_length, -barb_cos);
            let back = op2(g, "mul", direction, back_scale);
            let side_scale = op2(g, "mul", barb_length, barb_sin);
            let side = op2(g, "mul", normal, side_scale);
            let barb_a = op2(g, "add", back, side);
            let barb_b = op2(g, "sub", back, side);

            // Coverage of a stroke of the thickness, with its edge a pixel wide.
            let stroke = |from: Ref, to: Ref| -> Ref {
                let along = op2(g, "sub", to, from);
                let away = op2(g, "sub", point, from);
                let projected = op2(g, "dot", away, along);
                let along_sq = op2(g, "dot", along, along);
                let denominator = op2(g, "max", along_sq, 1e-12);
                let ratio = op2(g, "div", projected, denominator);
                let t = clamp_range(g, ratio, 0.0, 1.0);
                let stretched = op2(g, "mul", along, t);
                let rest = op2(g, "sub", away, stretched);
                let distance = op1(g, "length", rest);
                let half = op2(g, "div", thickness, 2.0);
                let half_pixel_low = op2(g, "div", pixel, 2.0);
                let low = op2(g, "sub", half, half_pixel_low);
                let half_pixel_high = op2(g, "div", pixel, 2.0);
                let high = op2(g, "add", half, half_pixel_high);
                let edge = op3(g, "smoothstep", low, high, distance);
                op2(g, "sub", 1.0, edge)
            };
            let first = stroke(centre, head);
            let second_to = op2(g, "add", head, barb_a);
            let second = stroke(head, second_to);
            let upper = op2(g, "max", first, second);
            let third_to = op2(g, "add", head, barb_b);
            let third = stroke(head, third_to);
            let drawn = op2(g, "max", upper, third);
            // Motion too small to see draws no arrow.
            let visible = op2(g, "step", MIN_ARROW, length);
            let masked = op2(g, "mul", drawn, visible);
            let next = op2(g, "max", body.state("Coverage"), masked);
            body.set("Coverage", next);
        },
    );

    let below = sample_clamped(g, colour_input, uv(g), 0);
    let below_split = g.op("separate-vector", below);
    let (w, below_xyz) = (
        below_split.out("w"),
        vec_of(
            g,
            WgslType::Vec3f,
            (
                below_split.out("x"),
                below_split.out("y"),
                below_split.out("z"),
            ),
        ),
    );
    let mixed = op3(g, "mix", below_xyz, arrow, coverage.get("Coverage"));
    let mixed_split = g.op("separate-vector", mixed);
    let colour = vec_of(
        g,
        WgslType::Vec4f,
        (
            mixed_split.out("x"),
            mixed_split.out("y"),
            mixed_split.out("z"),
            w,
        ),
    );
    g.output("color", colour, Output::inferred().label("Color"));
}

pub fn all() -> Vec<GroupSpec> {
    vec![
        GroupSpec::new(
            FLOW_WHEEL,
            "Flow Wheel",
            "color",
            &["vector", "max"],
            &["color"],
            flow_wheel_body,
        )
        .aliases(&["Direction Wheel", "Motion Wheel"])
        .helper(&["Motion"]),
        GroupSpec::new(
            "std-flow-to-color",
            "Flow to Color",
            "color",
            &["flow", "max"],
            &["color"],
            flow_to_color_body,
        )
        .aliases(&[
            "Flow Colour",
            "Motion Colour",
            "Direction Colour",
            "Flow Hue",
        ])
        .section(&["Motion"]),
        GroupSpec::new(
            "std-flow-legend",
            "Flow Legend",
            "color",
            &[],
            &["color"],
            flow_legend_body,
        )
        .aliases(&["Direction Legend", "Flow Key", "Motion Legend"])
        .section(&["Motion"]),
        GroupSpec::new(
            "std-motion-arrows",
            "Motion Arrows",
            "texture",
            &["color", "flow", "cell", "scale", "thickness", "arrow"],
            &["color"],
            motion_arrows_body,
        )
        .aliases(&["Flow Arrows", "Vector Field", "Arrows"])
        .section(&["Motion"]),
    ]
}
