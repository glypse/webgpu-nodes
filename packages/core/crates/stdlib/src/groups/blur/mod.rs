//! Blurs: each runs a one-dimensional kernel horizontally, renders it to a
//! texture, then runs it vertically on that and renders the result. With a
//! direction, the kernel runs once along an angle; unseparated, a
//! two-dimensional kernel does all of it in one go.

mod kernel;
mod reduced;
mod runs;
mod variable;

use std::f64::consts::PI;

use shader_graph::types::WgslType;

use self::kernel::{BOX_BLUR_1D, BOX_BLUR_2D, GAUSSIAN_BLUR_1D, GAUSSIAN_BLUR_2D, edges};
use self::reduced::reduced_blur;
use self::runs::BOX_BLUR_AXES;
use crate::builder::{EnumRef, Frame, GroupBuilder, GroupSpec, Input, Output, Ref, Variant};
use crate::groups::helpers::resolution;

pub const GAUSSIAN_BLUR: &str = "std-gaussian-blur";
pub const BOX_BLUR_ONCE: &str = "std-box-blur-once";
pub const VARIABLE_BLUR: &str = "std-variable-blur";
const BLUR_INPUTS: [&str; 6] = [
    "texture",
    "radius",
    "edges",
    "separable",
    "direction",
    "angle",
];
/// A Gaussian blur also has `quality`, which only a separable blur shows.
const GAUSSIAN_INPUTS: [&str; 7] = [
    "texture",
    "radius",
    "edges",
    "separable",
    "direction",
    "angle",
    "quality",
];

struct BlurInputs {
    texture: Ref,
    radius: Ref,
    edges: Ref,
    direction: EnumRef,
    separable: EnumRef,
    angle: Ref,
    /// `auto` or `exact`, for a Gaussian blur.
    quality: Option<EnumRef>,
}

fn blur_inputs(g: &GroupBuilder<'_>, quality: bool) -> BlurInputs {
    let texture = g.input("texture", Input::new(WgslType::Texture).label("Texture"));
    let t = g.type_variable("t", "T", &[WgslType::F32, WgslType::Vec2f]);
    let radius = g.input(
        "radius",
        Input::new(&t).label("Radius").default(0.01).min(0.0),
    );
    let edges = edges(g).value();
    let direction = g.enum_input("direction", Input::toggle(false).label("Direction"));
    let separable = g.enum_input(
        "separable",
        Input::toggle(true)
            .label("Separable")
            .owner(&direction, &[0]),
    );
    let angle = g.input(
        "angle",
        Input::new(WgslType::F32)
            .label("Angle")
            .default(0.0)
            .owner(&direction, &[1]),
    );
    let quality = quality.then(|| {
        g.enum_input(
            "quality",
            Input::enumeration(
                [
                    Variant::new(0, "Exact"),
                    Variant::new(1, "Auto").falls_back_to(0),
                ],
                1,
            )
            .label("Quality")
            .owner(&separable, &[1]),
        )
    });
    BlurInputs {
        texture,
        radius,
        edges,
        direction,
        separable,
        angle,
        quality,
    }
}

/// A blur by `along`, a one-dimensional kernel, or `around`, a two-dimensional one. `quality`
/// adds the choice of reducing a large radius, for a Gaussian.
fn blur_body(g: &GroupBuilder<'_>, along: &str, around: &str, quality: bool) {
    let inputs = blur_inputs(g, quality);
    let note = if quality {
        "The radius is a fraction of the canvas' height, like UV,\nso any resolution blurs alike: in pixels, per axis.\nQuality Auto blurs a reduced copy above 64 pixels, and acts as\nExact where the radius varies per pixel."
    } else {
        "The radius is a fraction of the canvas' height, like UV,\nso any resolution blurs alike: in pixels, per axis."
    };
    let (pixels, canvas) = g.frame(Frame::new("Pixels").note(note), || {
        let canvas = resolution(g);
        let scaled = g.op("mul", (inputs.radius, g.constant(WgslType::Vec2f, 1.0)));
        let height = g.op("separate-vector", canvas).out("y");
        (g.op("mul", (scaled, height)).first(), canvas)
    });
    // A box blur's axes are a group of their own, which makes them of runs where that pays.
    let boxed = along == BOX_BLUR_1D;
    let pixels_split = (!boxed).then(|| g.op("separate-vector", pixels));
    let step = g.op("div", (1.0, canvas)).first();
    let edges = inputs.edges;
    let plain = || {
        let pixels_split = pixels_split.expect("split with the other kernels");
        let (pixels_x, pixels_y) = (pixels_split.out("x"), pixels_split.out("y"));
        let step_split = g.op("separate-vector", step);
        let (step_x, step_y) = (step_split.out("x"), step_split.out("y"));
        // The horizontal blur's colour is premultiplied, which the vertical blur reads paired.
        let horizontal = g
            .call(along)
            .input("texture", inputs.texture)
            .input("direction", g.vec(WgslType::Vec2f, (step_x, 0.0)))
            .input("radius", pixels_x)
            .input("edges", edges)
            .input("premultiplied", 1.0)
            .add()
            .out("color");
        // The horizontal blur's colour, linked to a Texture input, is rendered first.
        g.call(along)
            .input("texture", horizontal)
            .input("direction", g.vec(WgslType::Vec2f, (0.0, step_y)))
            .input("radius", pixels_y)
            .input("edges", edges)
            .input("paired", 1.0)
            .add()
            .out("color")
    };
    let vertical = if boxed {
        g.call(BOX_BLUR_AXES)
            .input("texture", inputs.texture)
            .input(
                "radius",
                g.op("mul", (inputs.radius, g.constant(WgslType::Vec2f, 1.0))),
            )
            .input("edges", edges)
            .add()
            .out("color")
    } else {
        plain()
    };
    let exact = g
        .call(around)
        .input("texture", inputs.texture)
        .input("step", step)
        .input("radius", pixels)
        .input("edges", edges)
        .add()
        .out("color");
    let along_angle = g.frame(
        Frame::new("Along the angle").note(
            "A pixel's step along the angle, in degrees from the x axis,\nand the radius that way: per axis radii make an ellipse.",
        ),
        || {
            let radians = g.op("mul", (inputs.angle, PI / 180.0)).first();
            let unit = g
                .vec(WgslType::Vec2f, (g.op("cos", radians), g.op("sin", radians)))
                .first();
            g.call(along)
                .input("texture", inputs.texture)
                .input("direction", g.op("div", (unit, canvas)))
                .input("radius", g.op("length", g.op("mul", (pixels, unit))))
                .input("edges", edges)
                .add()
                .out("color")
        },
    );
    let separated = match &inputs.quality {
        Some(quality) => {
            let reduced = reduced_blur(g, along, &inputs);
            g.match_on(quality)
                .case(0, vertical)
                .case(1, reduced)
                .add()
                .first()
        }
        None => vertical,
    };
    let both_axes = g
        .match_on(&inputs.separable)
        .case(0, exact)
        .case(1, separated)
        .add()
        .first();
    let color = g
        .match_on(&inputs.direction)
        .case(0, both_axes)
        .case(1, along_angle)
        .add()
        .first();
    g.output(
        "texture",
        color,
        Output::new(WgslType::Texture).label("Texture"),
    );
}

pub fn all() -> Vec<GroupSpec> {
    let mut groups = kernel::all();
    groups.extend([
        GroupSpec::new(
            GAUSSIAN_BLUR,
            "Gaussian Blur",
            "texture",
            &GAUSSIAN_INPUTS,
            &["texture"],
            |g| blur_body(g, GAUSSIAN_BLUR_1D, GAUSSIAN_BLUR_2D, true),
        )
        .aliases(&["Blur", "Soften", "Defocus", "Gaussian"])
        .section(&["Blur"]),
        GroupSpec::new(
            BOX_BLUR_ONCE,
            "Box Blur Once",
            "texture",
            &BLUR_INPUTS,
            &["texture"],
            |g| blur_body(g, BOX_BLUR_1D, BOX_BLUR_2D, false),
        )
        .helper(&["Blur"]),
        GroupSpec::new(
            VARIABLE_BLUR,
            "Variable Blur",
            "texture",
            &["texture", "radius", "edges"],
            &["texture"],
            variable::variable_body,
        )
        .aliases(&[
            "Progressive Blur",
            "Tilt Shift",
            "Blur Map",
            "Lens Blur Map",
        ])
        .section(&["Blur"]),
    ]);
    groups
}
