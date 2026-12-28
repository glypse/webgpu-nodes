//! `std-blend` on the CPU, against the formulas written out here. The
//! reference follows the W3C Compositing and Blending Level 1 spec for the modes
//! it defines and Photoshop's published formulas for the rest (the sources are
//! in `docs/plans/artist-groups.md`); it doesn't read the group's source or WGSL.

use serde_json::{Value, json};
use shader_graph::evaluate::{EvalOptions, evaluate_with};
use shader_graph::graph::{GraphModel, GraphProject, GroupSide, IdSource};
use shader_graph::library;

const MODES: [&str; 27] = [
    "normal",
    "dissolve",
    "darken",
    "multiply",
    "color_burn",
    "linear_burn",
    "darker_color",
    "lighten",
    "screen",
    "color_dodge",
    "linear_dodge",
    "lighter_color",
    "overlay",
    "soft_light",
    "hard_light",
    "vivid_light",
    "linear_light",
    "pin_light",
    "hard_mix",
    "difference",
    "exclusion",
    "subtract",
    "divide",
    "hue",
    "saturation",
    "color",
    "luminosity",
];
const HUE_FAMILY: [&str; 4] = ["hue", "saturation", "color", "luminosity"];

#[derive(Clone, Copy, Debug)]
enum Space {
    Perceptual,
    Linear,
}

#[derive(Clone, Copy)]
enum Model {
    Photoshop,
    OkLch,
}

// ---- Reference -----------------------------------------------------------

fn clamp01(x: f64) -> f64 {
    x.clamp(0.0, 1.0)
}

/// sRGB's transfer function, as the spec's CSS Color 4 text gives it, odd in
/// each channel so values past 0 and 1 map back exactly.
fn encode(x: f64) -> f64 {
    let m = x.abs();
    let curved = if m <= 0.0031308 {
        12.92 * m
    } else {
        1.055 * m.powf(1.0 / 2.4) - 0.055
    };
    curved.copysign(x)
}

fn decode(x: f64) -> f64 {
    let m = x.abs();
    let linear = if m <= 0.04045 {
        m / 12.92
    } else {
        ((m + 0.055) / 1.055).powf(2.4)
    };
    linear.copysign(x)
}

/// B(cb, cs) for one channel, for the separable modes.
fn separable(mode: &str, cb: f64, cs: f64) -> f64 {
    let hard_light = |b: f64, s: f64| {
        if s <= 0.5 {
            b * 2.0 * s
        } else {
            let t = 2.0 * s - 1.0;
            b + t - b * t
        }
    };
    match mode {
        "normal" | "dissolve" => cs,
        "darken" => cb.min(cs),
        "multiply" => cb * cs,
        "color_burn" => {
            if cb >= 1.0 {
                1.0
            } else if cs <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - cb) / cs).min(1.0)
            }
        }
        "linear_burn" => (cb + cs - 1.0).max(0.0),
        "lighten" => cb.max(cs),
        "screen" => cb + cs - cb * cs,
        "color_dodge" => {
            if cb <= 0.0 {
                0.0
            } else if cs >= 1.0 {
                1.0
            } else {
                (cb / (1.0 - cs)).min(1.0)
            }
        }
        "linear_dodge" => (cb + cs).min(1.0),
        "overlay" => hard_light(cs, cb),
        "soft_light" => {
            if cs <= 0.5 {
                cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
            } else {
                let d = if cb <= 0.25 {
                    ((16.0 * cb - 12.0) * cb + 4.0) * cb
                } else {
                    cb.sqrt()
                };
                cb + (2.0 * cs - 1.0) * (d - cb)
            }
        }
        "hard_light" => hard_light(cb, cs),
        "vivid_light" => {
            if cs <= 0.5 {
                separable("color_burn", cb, 2.0 * cs)
            } else {
                separable("color_dodge", cb, 2.0 * cs - 1.0)
            }
        }
        "linear_light" => (cb + 2.0 * cs - 1.0).clamp(0.0, 1.0),
        "pin_light" => {
            if cs <= 0.5 {
                cb.min(2.0 * cs)
            } else {
                cb.max(2.0 * cs - 1.0)
            }
        }
        "hard_mix" => {
            if cb + cs >= 1.0 {
                1.0
            } else {
                0.0
            }
        }
        "difference" => (cb - cs).abs(),
        "exclusion" => cb + cs - 2.0 * cb * cs,
        "subtract" => (cb - cs).max(0.0),
        "divide" => {
            if cs <= 0.0 {
                1.0
            } else {
                (cb / cs).min(1.0)
            }
        }
        other => panic!("{other} is not separable"),
    }
}

fn lum(c: [f64; 3]) -> f64 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn sat(c: [f64; 3]) -> f64 {
    c.iter().cloned().fold(f64::MIN, f64::max) - c.iter().cloned().fold(f64::MAX, f64::min)
}

fn clip_color(c: [f64; 3]) -> [f64; 3] {
    let l = lum(c);
    let n = c.iter().cloned().fold(f64::MAX, f64::min);
    let x = c.iter().cloned().fold(f64::MIN, f64::max);
    let mut out = c;
    if n < 0.0 {
        for v in out.iter_mut() {
            *v = l + (*v - l) * l / (l - n);
        }
    }
    if x > 1.0 {
        for v in out.iter_mut() {
            *v = l + (*v - l) * (1.0 - l) / (x - l);
        }
    }
    out
}

fn set_lum(c: [f64; 3], l: f64) -> [f64; 3] {
    let d = l - lum(c);
    clip_color([c[0] + d, c[1] + d, c[2] + d])
}

fn set_sat(c: [f64; 3], s: f64) -> [f64; 3] {
    let max = c.iter().cloned().fold(f64::MIN, f64::max);
    let min = c.iter().cloned().fold(f64::MAX, f64::min);
    if max > min {
        c.map(|v| (v - min) * s / (max - min))
    } else {
        [0.0; 3]
    }
}

/// B(cb, cs) of the non-separable modes in the Photoshop model: the spec's
/// SetLum and SetSat, in the space's domain.
fn photoshop_non_separable(mode: &str, cb: [f64; 3], cs: [f64; 3]) -> [f64; 3] {
    match mode {
        "hue" => set_lum(set_sat(cs, sat(cb)), lum(cb)),
        "saturation" => set_lum(set_sat(cb, sat(cs)), lum(cb)),
        "color" => set_lum(cs, lum(cb)),
        "luminosity" => set_lum(cb, lum(cs)),
        other => panic!("{other} is not non-separable"),
    }
}

/// Ottosson's OKLab, from linear sRGB.
fn linear_to_oklab(c: [f64; 3]) -> [f64; 3] {
    let [r, g, b] = c;
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    ]
}

fn oklab_to_linear(c: [f64; 3]) -> [f64; 3] {
    let [lab_l, a, b] = c;
    let l = (lab_l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m = (lab_l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s = (lab_l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
    [
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    ]
}

fn oklab_to_oklch(lab: [f64; 3]) -> [f64; 3] {
    let chroma = (lab[1] * lab[1] + lab[2] * lab[2]).sqrt();
    let hue = lab[2].atan2(lab[1]).to_degrees().rem_euclid(360.0);
    [lab[0], chroma, hue]
}

fn oklch_to_oklab(lch: [f64; 3]) -> [f64; 3] {
    let h = lch[2].to_radians();
    [lch[0], lch[1] * h.cos(), lch[1] * h.sin()]
}

fn in_gamut(c: [f64; 3]) -> bool {
    c.iter().all(|v| (-1e-9..=1.0 + 1e-9).contains(v))
}

/// The composite of the spec's formula for one pixel: the base and blend
/// straight-alpha, the blend's alpha times the opacity. `None` when the
/// OKLch model's colour is out of gamut, where the group clips by chroma and
/// the reference doesn't follow.
fn reference(
    mode: &str,
    space: Space,
    model: Model,
    base: [f64; 4],
    blend: [f64; 4],
    opacity: f64,
) -> Option<[f64; 4]> {
    // Normal and Dissolve keep out-of-range colours; the other formulas are
    // defined on 0 to 1, so their inputs are clamped.
    let keeps_range = mode == "normal" || mode == "dissolve";
    let fit = |c: f64| if keeps_range { c } else { clamp01(c) };
    let base_linear = [0, 1, 2].map(|i| fit(base[i]));
    let blend_linear = [0, 1, 2].map(|i| fit(blend[i]));
    let to_domain = |c: [f64; 3]| match space {
        Space::Perceptual => c.map(encode),
        Space::Linear => c,
    };
    let cb = to_domain(base_linear);
    let cs = to_domain(blend_linear);
    let ab = clamp01(base[3]);
    let a_s = clamp01(blend[3]) * clamp01(opacity);

    let b: [f64; 3] = if HUE_FAMILY.contains(&mode) {
        match model {
            Model::Photoshop => photoshop_non_separable(mode, cb, cs),
            Model::OkLch => {
                let lab_base = linear_to_oklab(base_linear);
                let lab_blend = linear_to_oklab(blend_linear);
                let base_lch = oklab_to_oklch(lab_base);
                let blend_lch = oklab_to_oklch(lab_blend);
                let is_grey = |lch: [f64; 3]| lch[1] < 1e-4;
                let lch = match mode {
                    "hue" if is_grey(blend_lch) => base_lch,
                    "saturation" if is_grey(base_lch) => base_lch,
                    "hue" => [base_lch[0], base_lch[1], blend_lch[2]],
                    "saturation" => [base_lch[0], blend_lch[1], base_lch[2]],
                    "color" => [base_lch[0], blend_lch[1], blend_lch[2]],
                    _ => [blend_lch[0], base_lch[1], base_lch[2]],
                };
                let linear = oklab_to_linear(oklch_to_oklab(lch));
                if !in_gamut(linear) {
                    return None;
                }
                to_domain(linear)
            }
        }
    } else if mode == "darker_color" || mode == "lighter_color" {
        // Whole-colour choices: the blend when it's darker (or lighter) than the base.
        let blend_wins = if mode == "darker_color" {
            lum(cs) < lum(cb)
        } else {
            lum(cs) > lum(cb)
        };
        if blend_wins { cs } else { cb }
    } else {
        [0, 1, 2].map(|i| separable(mode, cb[i], cs[i]))
    };

    let ao = a_s + ab * (1.0 - a_s);
    let co =
        [0, 1, 2].map(|i| cs[i] * a_s * (1.0 - ab) + cb[i] * ab * (1.0 - a_s) + a_s * ab * b[i]);
    let rgb_domain = if ao > 0.0 {
        co.map(|v| v / ao)
    } else {
        [0.0; 3]
    };
    let rgb = match space {
        Space::Perceptual => rgb_domain.map(decode),
        Space::Linear => rgb_domain,
    };
    Some([rgb[0], rgb[1], rgb[2], ao])
}

// ---- The group on the CPU ------------------------------------------------

fn declare(id: &str, value: [f64; 4]) -> Value {
    json!({
        "id": id,
        "type": "declare",
        "data": {
            "types": { "declare": "vec4f" },
            "values": { "x": value[0], "y": value[1], "z": value[2], "w": value[3] }
        },
        "position": { "x": 0, "y": 0 }
    })
}

fn socket(side: GroupSide, label: &str) -> String {
    let entry = library::entries()
        .iter()
        .find(|e| e.id == "std-blend")
        .expect("std-blend is in the library");
    entry
        .definition()
        .interface(side)
        .iter()
        .find(|h| h.label == label)
        .unwrap_or_else(|| panic!("std-blend has no socket \"{label}\""))
        .id
        .clone()
}

fn enum_index(variants: &[&str], name: &str) -> f64 {
    variants
        .iter()
        .position(|v| *v == name)
        .unwrap_or_else(|| panic!("{name} is a variant")) as f64
}

/// The group's Color output at a pixel, with `base` and `blend` declared as given.
fn evaluate_blend(
    mode: &str,
    space: Space,
    model: Model,
    base: [f64; 4],
    blend: [f64; 4],
    opacity: f64,
    seed: i32,
) -> [f64; 4] {
    let reference_group = library::entries()
        .iter()
        .find(|e| e.id == "std-blend")
        .expect("std-blend is in the library")
        .reference
        .clone();
    let mode_index = enum_index(&MODES, mode);
    let space_index = match space {
        Space::Perceptual => 0.0,
        Space::Linear => 1.0,
    };
    let model_index = match model {
        Model::Photoshop => 0.0,
        Model::OkLch => 1.0,
    };
    let root = json!({
        "definitions": {
            "__root__": {
                "nodes": [
                    declare("base", base),
                    declare("blend", blend),
                    {
                        "id": "opacity",
                        "type": "declare",
                        "data": { "types": { "declare": "f32" }, "values": { "x": opacity } },
                        "position": { "x": 0, "y": 0 }
                    },
                    {
                        "id": "blend-node",
                        "type": "node-group",
                        "data": {
                            "values": {
                                socket(GroupSide::Input, "Mode"): mode_index,
                                socket(GroupSide::Input, "Space"): space_index,
                                socket(GroupSide::Input, "Model"): model_index,
                                socket(GroupSide::Input, "Seed"): seed
                            }
                        },
                        "position": { "x": 0, "y": 0 },
                        "group": { "definitionRef": reference_group, "locked": true }
                    }
                ],
                "edges": [
                    { "id": "e1", "source": "base", "target": "blend-node", "sourceHandle": "value", "targetHandle": socket(GroupSide::Input, "Base") },
                    { "id": "e2", "source": "blend", "target": "blend-node", "sourceHandle": "value", "targetHandle": socket(GroupSide::Input, "Blend") },
                    { "id": "e3", "source": "opacity", "target": "blend-node", "sourceHandle": "value", "targetHandle": socket(GroupSide::Input, "Opacity") }
                ]
            }
        },
        "settings": {
            "canvas": { "width": 16, "height": 16, "followPreview": false },
            "timing": { "fps": 60, "realtime": true },
            "colorSpace": "srgb"
        },
        "assets": []
    });
    let mut project = GraphProject::from_json(&root.to_string()).expect("the project loads");
    library::register(&mut project);
    let model_graph = GraphModel::with_ids(project, IdSource::sequential());
    let value = evaluate_with(
        &model_graph,
        "blend-node",
        &socket(GroupSide::Output, "Color"),
        &EvalOptions::default(),
        [0.5, 0.5],
    )
    .unwrap_or_else(|e| panic!("{mode}: {e:?}"));
    [value[0], value[1], value[2], value[3]]
}

/// Colour pairs covering the cube's corners, its middle and in-between values,
/// and the alphas 0, 0.5 and 1, paired so every alpha meets every other.
fn grid() -> Vec<([f64; 4], [f64; 4])> {
    let levels = [0.0, 0.25, 0.5, 0.75, 1.0];
    let alphas = [0.0, 0.5, 1.0];
    let mut pairs = Vec::new();
    // Equal channels (greys) and values past the cube, at every alpha pairing.
    for &v in &[0.0, 0.3, 0.5, 0.8, 1.0, -0.4, 1.6] {
        for (i, &a) in alphas.iter().enumerate() {
            let b = alphas[(i + 1) % 3];
            pairs.push(([v, v, v, a], [v, v, v, b]));
            pairs.push(([0.2, 0.7, 0.4, a], [v, v, v, b]));
            pairs.push(([v, v, v, a], [0.9, 0.1, 0.6, b]));
        }
    }
    let mut k = 0usize;
    for (i, &r) in levels.iter().enumerate() {
        for (j, &g) in levels.iter().enumerate() {
            let b = levels[(i + 2 * j) % levels.len()];
            let base = [r, g, b, alphas[(i + j) % 3]];
            let blend = [
                levels[(j + 3 * i) % levels.len()],
                levels[(i + 1) % levels.len()],
                levels[(k) % levels.len()],
                alphas[(k + 1) % 3],
            ];
            pairs.push((base, blend));
            k += 1;
        }
    }
    pairs
}

fn close(a: [f64; 4], b: [f64; 4], tolerance: f64) -> bool {
    a.iter()
        .zip(b.iter())
        .all(|(x, y)| (x - y).abs() <= tolerance)
}

#[test]
fn every_mode_matches_the_formulas_in_both_spaces() {
    let mut checked = 0;
    for mode in MODES {
        if mode == "dissolve" {
            continue;
        }
        for space in [Space::Perceptual, Space::Linear] {
            for model in [Model::Photoshop] {
                for (base, blend) in grid() {
                    let Some(expected) = reference(mode, space, model, base, blend, 1.0) else {
                        continue;
                    };
                    let actual = evaluate_blend(mode, space, model, base, blend, 1.0, 0);
                    assert!(
                        close(actual, expected, 1e-4),
                        "{mode} {space:?} base {base:?} blend {blend:?}: {actual:?}, expected {expected:?}"
                    );
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 2000, "{checked} points checked");
}

#[test]
fn the_oklch_model_matches_the_formulas_where_it_is_in_gamut() {
    for mode in HUE_FAMILY {
        for space in [Space::Perceptual, Space::Linear] {
            let mut checked = 0;
            for (base, blend) in grid() {
                let Some(expected) = reference(mode, space, Model::OkLch, base, blend, 1.0) else {
                    continue;
                };
                let actual = evaluate_blend(mode, space, Model::OkLch, base, blend, 1.0, 0);
                assert!(
                    close(actual, expected, 1e-3),
                    "{mode} base {base:?} blend {blend:?}: {actual:?}, expected {expected:?}"
                );
                checked += 1;
            }
            assert!(checked > 20, "{mode}: {checked} in gamut");
        }
    }
}

#[test]
fn opacity_scales_the_blend_alpha_and_the_colour_follows() {
    let base = [0.2, 0.4, 0.6, 1.0];
    let blend = [0.9, 0.1, 0.5, 1.0];
    for opacity in [0.0, 0.25, 0.5, 1.0] {
        let expected = reference(
            "multiply",
            Space::Linear,
            Model::Photoshop,
            base,
            blend,
            opacity,
        )
        .expect("multiply is in gamut");
        let actual = evaluate_blend(
            "multiply",
            Space::Linear,
            Model::Photoshop,
            base,
            blend,
            opacity,
            0,
        );
        assert!(
            close(actual, expected, 1e-4),
            "opacity {opacity}: {actual:?} vs {expected:?}"
        );
    }
}

#[test]
fn normal_passes_out_of_range_colours_through() {
    let base = [0.3, 0.6, 0.9, 1.0];
    let blend = [2.5, -0.5, 1.7, 1.0];
    for space in [Space::Perceptual, Space::Linear] {
        let actual = evaluate_blend("normal", space, Model::Photoshop, base, blend, 1.0, 0);
        assert!(close(actual, blend, 1e-4), "{space:?}: {actual:?}");
    }
}

#[test]
fn a_zero_alpha_blend_leaves_the_base() {
    let base = [0.3, 0.6, 0.9, 1.0];
    let blend = [1.0, 0.0, 0.0, 0.0];
    for mode in MODES {
        if mode == "dissolve" {
            continue;
        }
        let actual = evaluate_blend(
            mode,
            Space::Perceptual,
            Model::Photoshop,
            base,
            blend,
            1.0,
            0,
        );
        assert!(close(actual, base, 1e-5), "{mode}: {actual:?}");
    }
}

#[test]
fn dissolve_keeps_either_the_base_or_the_blend_opaque() {
    let base = [0.2, 0.4, 0.6, 1.0];
    let blend = [0.9, 0.1, 0.5, 0.5];
    let mut kept = 0;
    let total = 400;
    for seed in 0..total {
        let actual = evaluate_blend(
            "dissolve",
            Space::Linear,
            Model::Photoshop,
            base,
            blend,
            1.0,
            seed,
        );
        if close(actual, base, 1e-5) {
            continue;
        }
        assert!(
            close(actual, [0.9, 0.1, 0.5, 1.0], 1e-5),
            "seed {seed}: {actual:?}"
        );
        kept += 1;
    }
    let share = kept as f64 / total as f64;
    assert!(
        (share - 0.5).abs() < 0.08,
        "kept {share} of the pixels, expected the blend's alpha"
    );
}
