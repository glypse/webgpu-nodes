//! Pixel Sort on the CPU, on a small image whose texels are all distinct: the output is a
//! permutation of the input, masked-out pixels stay where they are, and each span is sorted.

use std::collections::BTreeSet;

use group_text::build;
use serde_json::json;
use shader_graph::evaluate::EvalOptions;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};
use shader_graph::library;

const W: i32 = 9;
const H: i32 = 6;
/// The sort key: the blue channel, which repeats, so spans have real ties and real order.
const KEY_RANGE: (f64, f64) = (0.2, 0.9);

/// The key is the sRGB-encoded blue channel, so the range is given in encoded units.
fn encoded(linear: f64) -> f64 {
    if linear <= 0.0031308 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

fn probe_source_with(angle: f64, lo: f64, hi: f64) -> String {
    format!(
        r#"group probe {{
  let x = floor(uv().x * {W})
  let y = floor((1 - uv().y) * {H})
  let ramp = x + y * 16
  let image = render @size(px({W}, {H})) {{
    @format(rgba32float) out color = vec4f(ramp, -ramp, mod(x * 7 + y * 5, 11) / 11.0, 1)
  }}
  let sorted = pixel_sort(image.color, angle = {angle:?}, key = blue, lower = {lo:?}, upper = {hi:?})
  out result: vec4f = sorted.color
  out source: vec4f = image.color
}}
"#,
        lo = lo,
        hi = hi,
    )
}

fn probe_source(angle: f64) -> String {
    probe_source_with(angle, KEY_RANGE.0, KEY_RANGE.1)
}

/// The probe's model, and the output ids of `result` and `source`.
fn model_of(source: &str) -> (GraphModel, String, String) {
    let built = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("{}\n{source}", lines.join("\n"))
    });
    let definition = &built.entries[0].definition;
    let output = |key: &str| {
        definition
            .outputs
            .iter()
            .find(|o| o.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("an output named {key}"))
            .id
            .clone()
    };
    let project = json!({
        "definitions": {
            "__root__": {
                "nodes": [
                    { "id": "out", "type": "frag-output", "data": {}, "position": { "x": 0, "y": 0 } },
                    { "id": "probe", "type": "node-group", "data": {}, "position": { "x": 0, "y": 0 },
                      "group": { "definitionRef": "probe", "locked": false } }
                ],
                "edges": [{ "id": "e", "source": "probe", "target": "out",
                    "sourceHandle": output("result"), "targetHandle": "color" }]
            },
            "probe": definition
        },
        "settings": { "canvas": { "width": W, "height": H, "followPreview": false },
            "timing": { "fps": 60, "realtime": true }, "colorSpace": "srgb" },
        "assets": []
    });
    let mut project = GraphProject::from_json(&project.to_string()).expect("the project loads");
    library::register(&mut project);
    (
        GraphModel::with_ids(project, IdSource::sequential()),
        output("result"),
        output("source"),
    )
}

/// The (input, output) colours of the probe's image, row by row from the top left.
fn sort_of(angle: f64) -> (Vec<[f64; 4]>, Vec<[f64; 4]>) {
    let (model, result, source) = model_of(&probe_source(angle));
    let options = EvalOptions {
        resolution: [f64::from(W), f64::from(H)],
        ..EvalOptions::default()
    };
    let pixels: Vec<[f64; 2]> = (0..H)
        .flat_map(|y| {
            (0..W).map(move |x| {
                [
                    (f64::from(x) + 0.5) / f64::from(W),
                    1.0 - (f64::from(y) + 0.5) / f64::from(H),
                ]
            })
        })
        .collect();
    let read = |handle: &str| -> Vec<[f64; 4]> {
        let flat = model
            .cpu_evaluate_pixels("probe", handle, &options, &pixels)
            .unwrap_or_else(|e| panic!("{e:?}"));
        flat.chunks(4).map(|c| [c[0], c[1], c[2], c[3]]).collect()
    };
    (read(&source), read(&result))
}

/// The elements of the sequence the angle gives, in order, each with the pixel it reads
/// and whether it starts a span. Mirrors the group's geometry: the major axis is x for
/// angles within 45 degrees of horizontal, lines shear by `tan` in 16.16 fixed point, and
/// a line that wraps past the image's edge starts a span again.
fn sequence(angle: f64) -> Vec<Vec<(usize, usize, bool)>> {
    let (w, h) = (W as i64, H as i64);
    let folded = angle.rem_euclid(180.0);
    let folded = if folded > 90.0 {
        folded - 180.0
    } else {
        folded
    };
    if folded.abs() == 90.0 {
        // Lines are columns, sequenced top to bottom.
        return (0..w)
            .map(|x| (0..h).map(|y| (x as usize, y as usize, y == 0)).collect())
            .collect();
    }
    let slope = folded.to_radians().tan();
    let n = (slope * 65536.0 + 0.5).floor() as i64;
    (0..h)
        .map(|line| {
            let mut previous_period = None;
            (0..w)
                .map(|x| {
                    let shifted = line + ((x * n) >> 16);
                    let period = shifted.div_euclid(h);
                    let starts = previous_period.is_none_or(|p| p != period);
                    previous_period = Some(period);
                    (x as usize, shifted.rem_euclid(h) as usize, starts)
                })
                .collect()
        })
        .collect()
}

/// The spans of the sequence: the runs of selected pixels with no break between them, as
/// (pixel positions in order). A line's first element is always a break.
fn spans(angle: f64, input: &[[f64; 4]]) -> Vec<Vec<usize>> {
    let mut spans = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    for line in sequence(angle) {
        for (x, y, starts) in line {
            let at = y * W as usize + x;
            let selected = (KEY_RANGE.0..=KEY_RANGE.1).contains(&encoded(input[at][2]));
            if starts && !current.is_empty() {
                spans.push(std::mem::take(&mut current));
            }
            if selected {
                current.push(at);
            } else if !current.is_empty() {
                spans.push(std::mem::take(&mut current));
            }
        }
        if !current.is_empty() {
            spans.push(std::mem::take(&mut current));
        }
    }
    spans
}

fn check_angle(angle: f64) {
    let (input, output) = sort_of(angle);
    assert_eq!(input.len(), output.len());

    let as_set = |colours: &[[f64; 4]]| -> BTreeSet<[u64; 4]> {
        colours.iter().map(|c| c.map(f64::to_bits)).collect()
    };
    assert_eq!(
        as_set(&input),
        as_set(&output),
        "{angle}: not a permutation"
    );
    assert_eq!(
        input.len(),
        as_set(&input).len(),
        "the test image's texels are distinct"
    );

    let spans = spans(angle, &input);
    let mut in_a_span = vec![false; input.len()];
    for span in &spans {
        for &at in span {
            in_a_span[at] = true;
        }
        for pair in span.windows(2) {
            assert!(
                output[pair[0]][2] <= output[pair[1]][2],
                "{angle}: a span is out of order at {pair:?}: blue {} then {}",
                output[pair[0]][2],
                output[pair[1]][2]
            );
        }
    }
    for (at, colour) in input.iter().enumerate() {
        if !in_a_span[at] {
            assert_eq!(output[at], *colour, "{angle}: masked-out pixel {at} moved");
        }
    }
    let moved = input.iter().zip(&output).filter(|(a, b)| a != b).count();
    assert!(moved > 0, "{angle}: nothing moved");
}

#[test]
fn a_horizontal_sort_is_a_permutation_that_sorts_each_span_and_keeps_masked_pixels() {
    check_angle(0.0);
}

#[test]
fn a_vertical_sort_is_a_permutation_that_sorts_each_span_and_keeps_masked_pixels() {
    check_angle(90.0);
}

#[test]
fn a_sheared_sort_is_a_permutation_that_sorts_each_span_and_keeps_masked_pixels() {
    check_angle(30.0);
}
