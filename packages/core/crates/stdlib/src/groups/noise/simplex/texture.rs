//! OpenSimplex Noise in any dimension count, and Fractal Noise: its octaves
//! summed in Blender's fractal types (cycles/kernel/svm/fractal_noise.h).

use shader_graph::types::WgslType;

use super::lattices::{GRADIENT_NOISE_1D, OPENSIMPLEX_2D, OPENSIMPLEX_3D, OPENSIMPLEX_4D};
use super::orientation::{SIMPLEX_ORIENTATION, orientation_input, variant_input};
use crate::builder::{EnumRef, Frame, GroupBuilder, GroupSpec, Input, Output, Ref, TypeVar};
use crate::groups::helpers::component_sum;
use crate::groups::noise::coordinates::{NOISE_COORDINATES, coordinates_input};
pub const OPENSIMPLEX_NOISE: &str = "std-opensimplex-noise";
/// The options every noise takes, on a group whose coordinates are some type.
#[derive(Clone)]
struct NoiseOptions {
    variant: EnumRef,
    orientation: EnumRef,
    seed: Ref,
}

fn noise_options(g: &GroupBuilder<'_>, t: &TypeVar) -> NoiseOptions {
    NoiseOptions {
        variant: variant_input(g, Some(t)),
        orientation: orientation_input(g, t),
        seed: g.input("seed", Input::new(WgslType::I32).label("Seed").default(0)),
    }
}

fn opensimplex_noise_body(g: &GroupBuilder<'_>) {
    let (t, vector) = coordinates_input(g);
    let options = noise_options(g, &t);
    let coordinates = g
        .call(NOISE_COORDINATES)
        .input("vector", vector)
        .add()
        .out("coordinates");
    let lattice = g
        .call(SIMPLEX_ORIENTATION)
        .input("vector", coordinates)
        .input("variant", options.variant.value())
        .input("orientation", options.orientation.value())
        .add()
        .out("lattice");
    let value = g.frame(
        Frame::new("Lattices").note(
            "OpenSimplex2 in as many dimensions as Vector has components,\nplain gradient noise for a single one. In [-1, 1].",
        ),
        || {
            // The line only runs for a scalar, but its input is a scalar in every width.
            let scalar = component_sum(g, coordinates);
            let line = g
                .call(GRADIENT_NOISE_1D)
                .input("value", scalar)
                .input("seed", options.seed)
                .add()
                .out("value");
            let lattice_value = |group: &str| {
                g.call(group)
                    .input("lattice", lattice)
                    .input("variant", options.variant.value())
                    .input("seed", options.seed)
                    .add()
                    .out("value")
            };
            g.width_switch(
                coordinates,
                (
                    line,
                    lattice_value(OPENSIMPLEX_2D),
                    lattice_value(OPENSIMPLEX_3D),
                    lattice_value(OPENSIMPLEX_4D),
                ),
            )
        },
    );
    g.output("value", value, Output::new(WgslType::F32).label("Value"));
}

pub fn all() -> Vec<GroupSpec> {
    vec![
        GroupSpec::new(
            OPENSIMPLEX_NOISE,
            "OpenSimplex Noise",
            "texture",
            &["vector", "variant", "orientation", "seed"],
            &["value"],
            opensimplex_noise_body,
        )
        .aliases(&[
            "Simplex Noise",
            "OpenSimplex2",
            "SuperSimplex",
            "Gradient Noise",
            "Perlin",
        ])
        .helper(&["OpenSimplex"]),
    ]
}
