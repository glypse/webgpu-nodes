//! Operations of nodes that aren't kernels. The node definitions call these too,
//! so the editor's evaluation and the executed program compute the same values.

use graph_math::curve::{CurvePoint, evaluate_curve};
use graph_math::ramp::{RampColorStop, RampModes, evaluate_ramp};

use crate::value::{Lanes, Ty, Value, coerce};

/// Maps each component of `value` through the curve, mixed with the value by
/// `factor` (past 1, the mapping is exaggerated).
pub fn curve_map(points: &[CurvePoint], factor: f64, value: &[f64], output: Ty) -> Value {
    curve_lanes(points, factor, &Lanes::of(value), output).to_vec()
}

/// `curve_map` on registers, which the executor runs without allocating.
pub(crate) fn curve_lanes(points: &[CurvePoint], factor: f64, value: &Lanes, output: Ty) -> Lanes {
    value
        .map(|x| x * (1.0 - factor) + evaluate_curve(points, x) * factor)
        .coerce(output)
}

/// The colour a ramp gives at `factor`, from its stops: each one's position
/// and its colour's components, which may be fewer than four. Alpha is read
/// only for an output with four components.
pub fn ramp_color(stops: &[(f64, &[f64])], factor: f64, modes: [f64; 3], output: Ty) -> Value {
    let width = output.components();
    let colors: Vec<RampColorStop> = stops
        .iter()
        .map(|&(position, c)| {
            let at = |i: usize, d: f64| c.get(i).copied().unwrap_or(d);
            let alpha = if width == 4 { at(3, 1.0) } else { 1.0 };
            RampColorStop {
                position,
                color: [at(0, 0.0), at(1, 0.0), at(2, 0.0), alpha],
            }
        })
        .collect();
    let modes = RampModes {
        interpolation: modes[0] as i64,
        space: modes[1] as i64,
        hue: modes[2] as i64,
    };
    let color = evaluate_ramp(&colors, factor, modes);
    coerce(&color[..width], output)
}

/// The case a Match's selector picks, of the variant values `cases`: as the
/// enum reads a stored value, an unknown one picks the first case.
pub fn match_case(cases: impl Iterator<Item = i64> + Clone, selected: f64) -> i64 {
    let value = selected.trunc() as i64;
    cases
        .clone()
        .find(|v| *v == value)
        .or_else(|| cases.clone().next())
        .unwrap_or(0)
}

/// The case an Index Switch of `count` cases picks for `index`: the nearest
/// when it's out of range.
pub fn index_switch_case(count: usize, index: f64) -> i64 {
    let count = count.max(1);
    index.max(0.0).min((count - 1) as f64) as i64
}
