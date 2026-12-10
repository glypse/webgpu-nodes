//! Building blocks for motion estimation. Flow textures hold a motion vector
//! in rg, in UV units with y up: what is at uv now was at uv - v before.

mod flow;
mod optical_flow;

use shader_graph::types::{InputValue, WgslType};

use crate::builder::{
    Frame, GroupBuilder, GroupSpec, Input, Operand, Output, Ref, RepeatBody, RepeatItem, Size,
};
use crate::groups::helpers::{call_one, edge_mode, uv};

pub const LUMA: &str = "std-luma";
pub const WARP: &str = "std-warp";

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

/// The luma of a colour (its rgb), as the Luma group computes it.
fn luma_of(g: &GroupBuilder<'_>, color: Ref) -> Ref {
    let split = g.op("separate-vector", color);
    let rgb = vec_of(
        g,
        WgslType::Vec3f,
        (split.out("x"), split.out("y"), split.out("z")),
    );
    call_one(g, LUMA, "rgb", rgb, "luma")
}

fn luma_body(g: &GroupBuilder<'_>) {
    let rgb = g.input("rgb", Input::new(WgslType::Vec3f).label("Linear RGB"));
    let weights = InputValue::vector(&[0.2126, 0.7152, 0.0722]);
    let luma = op2(g, "dot", rgb, weights);
    g.output("luma", luma, Output::inferred().label("Luma"));
}

fn previous_frame_body(g: &GroupBuilder<'_>) {
    let texture = g.input("texture", Input::new(WgslType::Texture).label("Texture"));
    // Previous is a second item, holding last frame's input, because a value read
    // straight from the zone's start can't leave the zone.
    let size = Size::Scale {
        scale: Operand::from(1.0),
        like: Some(texture.into()),
    };
    let zone = g.simulation(
        vec![
            RepeatItem::new("image", WgslType::Texture, texture).size(size),
            RepeatItem::new("previous", WgslType::Texture, texture).size(size),
        ],
        |body: &RepeatBody<'_>| {
            body.set("image", texture);
            body.set("previous", body.state("image"));
        },
    );
    g.output(
        "previous",
        zone.get("previous"),
        Output::inferred().label("Previous"),
    );
    g.output(
        "current",
        zone.get("image"),
        Output::inferred().label("Current"),
    );
}

fn image_gradient_body(g: &GroupBuilder<'_>) {
    let texture = g.input("texture", Input::new(WgslType::Texture).label("Texture"));
    let level = g.input(
        "level",
        Input::new(WgslType::I32).label("Level").default(0).min(0.0),
    );
    let scharr = g.enum_input("scharr", Input::toggle(false).label("Scharr"));

    let (texel, uv_ref) = g.frame(
        Frame::new("Sampling").note(
            "The gradient is per texel of the level read, not of the canvas: the texel size\nis the texture's at that level, and y points up, as UV does.",
        ),
        || {
            let texel = g.op("texture-size", (texture, level)).out("texel");
            (texel, uv(g))
        },
    );
    let texel_split = g.op("separate-vector", texel);
    let (step_x, step_y) = (texel_split.out("x"), texel_split.out("y"));

    let luma_at = |at: Ref| -> Ref {
        let color = sample_clamped(g, texture, at, level);
        luma_of(g, color)
    };
    let offset = |dx: Ref, dy: Ref| -> Ref {
        let step = vec_of(g, WgslType::Vec2f, (dx, dy));
        op2(g, "add", uv_ref, step)
    };
    // The luma change across a row, `dy` texels up or down.
    let across_x = |dy: f64| -> Ref {
        let row = op2(g, "mul", step_y, dy);
        let ahead = luma_at(offset(step_x, row));
        let behind_step = op1(g, "negate", step_x);
        let behind = luma_at(offset(behind_step, row));
        op2(g, "sub", ahead, behind)
    };
    // The luma change up a column, `dx` texels across.
    let across_y = |dx: f64| -> Ref {
        let column = op2(g, "mul", step_x, dx);
        let up = luma_at(offset(column, step_y));
        let down_step = op1(g, "negate", step_y);
        let down = luma_at(offset(column, down_step));
        op2(g, "sub", up, down)
    };
    // Scharr weights each row or column 3, 10, 3, over 32: the same change per texel as
    // the central difference on a ramp.
    let weighted = |across: &dyn Fn(f64) -> Ref| -> Ref {
        let before = op2(g, "mul", 3.0, across(-1.0));
        let middle = op2(g, "mul", 10.0, across(0.0));
        let near = op2(g, "add", before, middle);
        let after = op2(g, "mul", 3.0, across(1.0));
        let sum = op2(g, "add", near, after);
        op2(g, "div", sum, 32.0)
    };
    let gradient_x = {
        let plain = {
            let change = across_x(0.0);
            op2(g, "div", change, 2.0)
        };
        let scharred = weighted(&across_x);
        g.match_on(&scharr)
            .case(0, plain)
            .case(1, scharred)
            .add()
            .first()
    };
    let gradient_y = {
        let plain = {
            let change = across_y(0.0);
            op2(g, "div", change, 2.0)
        };
        let scharred = weighted(&across_y);
        g.match_on(&scharr)
            .case(0, plain)
            .case(1, scharred)
            .add()
            .first()
    };
    let gradient = vec_of(g, WgslType::Vec2f, (gradient_x, gradient_y));
    g.output("gradient", gradient, Output::inferred().label("Gradient"));
}

fn warp_body(g: &GroupBuilder<'_>) {
    let texture = g.input("texture", Input::new(WgslType::Texture).label("Texture"));
    let flow = g.input("flow", Input::new(WgslType::Texture).label("Flow"));
    let amount = g.input(
        "amount",
        Input::new(WgslType::F32).label("Amount").default(1.0),
    );
    let edges = edge_mode(g);
    let at = uv(g);
    let displaced = g.frame(
        Frame::new("Displacement")
            .note("The flow at the pixel, scaled by the amount, taken back from its UV."),
        || {
            let vector = g
                .op("sample-texture", (flow, at, 0, edges.value(), 0))
                .out("color");
            let split = g.op("separate-vector", vector);
            let offset = vec_of(g, WgslType::Vec2f, (split.out("x"), split.out("y")));
            let scaled = op2(g, "mul", offset, amount);
            op2(g, "sub", at, scaled)
        },
    );
    let color = g
        .op("sample-texture", (texture, displaced, 0, edges.value(), 0))
        .out("color");
    g.output("color", color, Output::inferred().label("Color"));
}

fn flow_error_body(g: &GroupBuilder<'_>) {
    let previous = g.input("previous", Input::new(WgslType::Texture).label("Previous"));
    let current = g.input("current", Input::new(WgslType::Texture).label("Current"));
    let flow = g.input("flow", Input::new(WgslType::Texture).label("Flow"));
    let now = sample_clamped(g, current, uv(g), 0);
    let warped = g
        .call(WARP)
        .input("texture", previous)
        .input("flow", flow)
        .add()
        .out("color");
    let now_luma = luma_of(g, now);
    let warped_luma = luma_of(g, warped);
    let difference = op2(g, "sub", now_luma, warped_luma);
    let error = op1(g, "abs", difference);
    g.output("error", error, Output::inferred().label("Error"));
}

pub fn all() -> Vec<GroupSpec> {
    let mut groups = vec![
        GroupSpec::new(LUMA, "Luma", "color", &["rgb"], &["luma"], luma_body)
            .aliases(&["Luminance", "Greyscale", "Grayscale", "Brightness"])
            .section(&["Motion"]),
        GroupSpec::new(
            "std-previous-frame",
            "Previous Frame",
            "texture",
            &["texture"],
            &["previous", "current"],
            previous_frame_body,
        )
        .aliases(&["Last Frame", "Delay Frame", "Feedback", "History"])
        .section(&["Motion"]),
        GroupSpec::new(
            "std-image-gradient",
            "Image Gradient",
            "texture",
            &["texture", "level", "scharr"],
            &["gradient"],
            image_gradient_body,
        )
        .aliases(&["Gradient", "Derivative", "Edges", "Sobel", "Scharr"])
        .section(&["Motion"]),
        GroupSpec::new(
            WARP,
            "Warp",
            "texture",
            &["texture", "flow", "amount", "edges"],
            &["color"],
            warp_body,
        )
        .aliases(&["Displace", "Distort", "Advect", "Flow Warp"])
        .section(&["Motion"]),
        GroupSpec::new(
            "std-flow-error",
            "Flow Error",
            "texture",
            &["previous", "current", "flow"],
            &["error"],
            flow_error_body,
        )
        .aliases(&[
            "Motion Error",
            "Warp Error",
            "Temporal Error",
            "Compensation Error",
        ])
        .section(&["Motion"]),
    ];
    groups.extend(flow::all());
    groups.extend(optical_flow::all());
    groups
}
