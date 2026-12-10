//! The graph-math cases the player's TypeScript port must reproduce bit for
//! bit, at `fixtures/graph-math/cases.json`. Normal runs check the fixture
//! against these functions; `UPDATE_GRAPH_MATH=1` rewrites it.

use std::path::PathBuf;

use graph_math::color::{
    self, ColorMode, ColorSpace, Hsv, Lch, Rgb, color_to_linear, convert_color_mode,
    linear_to_color,
};
use graph_math::curve::{self, CurvePoint, CurvePointKind, CurveSegment, Vec2};
use graph_math::ramp::{self, RampColorStop, RampModes, Vec4};
use serde_json::{Value, json};

const NAN: f64 = f64::NAN;
const INF: f64 = f64::INFINITY;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/graph-math/cases.json")
}

/// Numbers JSON can't hold are strings, as in `fixtures/README.md`.
fn num(n: f64) -> Value {
    if n.is_nan() {
        json!("NaN")
    } else if n == INF {
        json!("Infinity")
    } else if n == -INF {
        json!("-Infinity")
    } else if n == 0.0 && n.is_sign_negative() {
        json!("-0")
    } else {
        json!(n)
    }
}

fn nums(values: &[f64]) -> Value {
    Value::Array(values.iter().map(|n| num(*n)).collect())
}

fn vec2(v: Vec2) -> Value {
    json!({ "x": num(v.x), "y": num(v.y) })
}

fn kind(kind: CurvePointKind) -> &'static str {
    match kind {
        CurvePointKind::Vector => "vector",
        CurvePointKind::Free => "free",
        CurvePointKind::Aligned => "aligned",
        CurvePointKind::Mirrored => "mirrored",
    }
}

fn curve_point(p: &CurvePoint) -> Value {
    json!({
        "x": num(p.x),
        "y": num(p.y),
        "kind": kind(p.kind),
        "left": vec2(p.left),
        "right": vec2(p.right),
    })
}

fn segment(s: &CurveSegment) -> Value {
    Value::Array(s.iter().map(|p| vec2(*p)).collect())
}

fn stop(s: &RampColorStop) -> Value {
    json!({ "position": num(s.position), "color": nums(&s.color) })
}

fn modes(m: RampModes) -> Value {
    json!({ "interpolation": m.interpolation, "space": m.space, "hue": m.hue })
}

fn rgb(c: Rgb) -> Value {
    json!({ "r": num(c.r), "g": num(c.g), "b": num(c.b) })
}

fn hsv(c: Hsv) -> Value {
    json!({ "h": num(c.h), "s": num(c.s), "v": num(c.v) })
}

fn lch(c: Lch) -> Value {
    json!({ "l": num(c.l), "c": num(c.c), "h": num(c.h) })
}

fn space(s: ColorSpace) -> Value {
    json!(match s {
        ColorSpace::Srgb => "srgb",
        ColorSpace::DisplayP3 => "display-p3",
    })
}

fn mode(m: ColorMode) -> Value {
    json!(m.name())
}

fn comps(c: [f64; 3]) -> Value {
    nums(&c)
}

fn point(x: f64, y: f64, kind: CurvePointKind, left: (f64, f64), right: (f64, f64)) -> CurvePoint {
    CurvePoint {
        x,
        y,
        kind,
        left: Vec2::new(left.0, left.1),
        right: Vec2::new(right.0, right.1),
    }
}

fn vector(x: f64, y: f64) -> CurvePoint {
    point(x, y, CurvePointKind::Vector, (-0.2, 0.3), (0.4, 0.1))
}

/// A small deterministic generator, so the cases are the same on every run.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next()
    }

    fn kind(&mut self) -> CurvePointKind {
        [
            CurvePointKind::Vector,
            CurvePointKind::Free,
            CurvePointKind::Aligned,
            CurvePointKind::Mirrored,
        ][(self.next() * 4.0) as usize % 4]
    }
}

const SCALARS: [f64; 27] = [
    0.0, -0.0, 1.0, -1.0, 0.5, 0.25, 0.0031308, 0.0031307, 0.04045, 0.1, 0.3, 0.7, 0.99, 1.01, 1.5,
    -0.25, 2.5, -2.5, 1e-12, -1e-12, 1e-300, 1e300, 360.0, -360.0, NAN, INF, -INF,
];

fn scalars(rng: &mut Lcg) -> Vec<f64> {
    let mut values = SCALARS.to_vec();
    values.extend((0..40).map(|_| rng.range(-0.2, 1.2)));
    values.extend((0..20).map(|_| rng.range(-3.0, 3.0)));
    values
}

/// Colours in linear RGB: edges, achromatic, past sRGB, HDR, NaN.
fn colours(rng: &mut Lcg) -> Vec<Rgb> {
    let mut list = vec![
        Rgb::new(0.0, 0.0, 0.0),
        Rgb::new(-0.0, 0.0, -0.0),
        Rgb::new(1.0, 1.0, 1.0),
        Rgb::new(1.0, 0.0, 0.0),
        Rgb::new(0.0, 1.0, 0.0),
        Rgb::new(0.0, 0.0, 1.0),
        Rgb::new(0.2, 0.2, 0.2),
        Rgb::new(0.0031308, 0.04045, 0.5),
        Rgb::new(1e-7, 1e-7, 1e-7),
        Rgb::new(-0.1, 0.5, 2.0),
        Rgb::new(4.0, 0.5, 0.1),
        Rgb::new(-0.2, -0.2, 1.4),
        Rgb::new(NAN, 0.5, 0.5),
        Rgb::new(0.3, 0.6, 0.9),
        Rgb::new(0.9, 0.1, 0.05),
    ];
    list.extend((0..30).map(|_| {
        Rgb::new(
            rng.range(-0.2, 1.2),
            rng.range(-0.2, 1.2),
            rng.range(-0.2, 1.2),
        )
    }));
    list
}

fn c4(r: f64, g: f64, b: f64, a: f64) -> Vec4 {
    [r, g, b, a]
}

fn stop_at(position: f64, color: Vec4) -> RampColorStop {
    RampColorStop { position, color }
}

fn stop_sets() -> Vec<(&'static str, Vec<RampColorStop>)> {
    vec![
        ("empty", vec![]),
        ("one", vec![stop_at(0.5, c4(0.2, 0.4, 0.9, 1.0))]),
        (
            "two",
            vec![
                stop_at(0.0, c4(0.0, 0.0, 0.0, 1.0)),
                stop_at(1.0, c4(1.0, 1.0, 1.0, 1.0)),
            ],
        ),
        (
            "mixed",
            vec![
                stop_at(0.0, c4(1.0, 0.0, 0.0, 1.0)),
                stop_at(0.3, c4(0.2, 0.2, 0.2, 1.0)),
                stop_at(0.3, c4(-0.1, 0.5, 2.0, 0.5)),
                stop_at(1.0, c4(0.0, 1.0, 0.0, 1.0)),
            ],
        ),
        (
            "greys",
            vec![
                stop_at(0.0, c4(0.5, 0.5, 0.5, 1.0)),
                stop_at(0.3, c4(1.0, 0.0, 0.0, 1.0)),
                stop_at(0.6, c4(0.5, 0.5, 0.5, 1.0)),
                stop_at(0.8, c4(0.0, 0.0, 1.0, 1.0)),
                stop_at(1.0, c4(0.5, 0.5, 0.5, 1.0)),
            ],
        ),
        (
            "ends",
            vec![
                stop_at(0.0, c4(0.0, 0.0, 0.0, 1.0)),
                stop_at(0.0, c4(-0.0, 0.0, 0.0, 0.2)),
                stop_at(0.5, c4(-0.0, 0.0, 0.0, 1.0)),
                stop_at(1.0, c4(1.0, 1.0, 1.0, 1.0)),
                stop_at(1.0, c4(0.9, 0.1, 0.1, 1.0)),
            ],
        ),
        (
            "hdr",
            vec![
                stop_at(0.0, c4(0.0, 0.0, 0.0, 1.0)),
                stop_at(0.4, c4(4.0, 0.5, 0.1, 1.0)),
                stop_at(0.9, c4(-0.2, 0.3, 1.5, 0.7)),
                stop_at(1.0, c4(0.1, 0.1, 0.1, 1.0)),
            ],
        ),
        (
            "hue",
            vec![
                stop_at(0.0, c4(1.0, 0.0, 0.0, 1.0)),
                stop_at(0.25, c4(1.0, 1.0, 0.0, 1.0)),
                stop_at(0.5, c4(0.0, 1.0, 1.0, 1.0)),
                stop_at(0.75, c4(0.0, 0.0, 1.0, 1.0)),
                stop_at(1.0, c4(1.0, 0.0, 0.0, 1.0)),
            ],
        ),
    ]
}

/// Every interpolation, space and hue mode; the hue only applies to polar spaces.
fn all_modes() -> Vec<RampModes> {
    let mut list = Vec::new();
    for interpolation in 0..6 {
        for space in 0..3 {
            let hues = if space == ramp::RAMP_RGB { 0..1 } else { 0..4 };
            for hue in hues {
                list.push(RampModes {
                    interpolation,
                    space,
                    hue,
                });
            }
        }
    }
    list
}

fn curve_sets(rng: &mut Lcg) -> Vec<Vec<CurvePoint>> {
    let mut sets = vec![
        curve::linear_curve(),
        vec![
            vector(0.0, 0.0),
            point(0.5, 0.9, CurvePointKind::Vector, (-0.2, 0.1), (0.3, -0.2)),
            vector(1.0, 0.2),
        ],
        vec![
            vector(0.0, 0.0),
            point(0.5, 0.9, CurvePointKind::Free, (-0.2, 0.1), (0.3, -0.2)),
            vector(1.0, 0.2),
        ],
        vec![
            vector(0.0, 0.0),
            point(0.5, 0.9, CurvePointKind::Aligned, (-0.2, 0.1), (0.3, -0.2)),
            vector(1.0, 0.2),
        ],
        vec![
            vector(0.0, 0.0),
            point(0.5, 0.9, CurvePointKind::Mirrored, (-0.2, 0.1), (0.3, -0.2)),
            vector(1.0, 0.2),
        ],
        vec![
            point(0.0, 0.1, CurvePointKind::Free, (0.0, 0.0), (0.4, 0.3)),
            point(0.6, 0.2, CurvePointKind::Free, (-0.3, 0.2), (0.2, 0.5)),
            point(1.0, 1.0, CurvePointKind::Mirrored, (-0.3, -0.1), (0.3, 0.1)),
        ],
        vec![
            point(0.0, 0.0, CurvePointKind::Free, (0.0, 0.0), (0.9, 0.5)),
            point(0.2, 1.0, CurvePointKind::Free, (-0.9, 0.3), (0.0, 0.0)),
        ],
        vec![
            point(0.0, 0.2, CurvePointKind::Mirrored, (-0.7, -0.4), (0.7, 0.4)),
            point(0.5, 0.8, CurvePointKind::Mirrored, (-0.6, 0.1), (0.6, -0.1)),
            point(1.0, 0.3, CurvePointKind::Mirrored, (-0.5, 0.0), (0.5, 0.0)),
        ],
        vec![
            vector(0.0, 0.0),
            vector(0.5, 0.2),
            point(0.5, 0.8, CurvePointKind::Free, (-0.2, 0.0), (0.2, 0.0)),
            vector(1.0, 1.0),
        ],
        vec![vector(0.4, 0.6)],
        vec![],
        vec![
            point(-0.0, -0.0, CurvePointKind::Free, (0.0, 0.0), (0.2, 0.1)),
            point(1.0, NAN, CurvePointKind::Free, (-0.1, 0.0), (0.0, 0.0)),
        ],
        vec![
            point(0.0, 0.0, CurvePointKind::Free, (0.3, 0.2), (-0.3, 0.2)),
            point(1.0, 1.0, CurvePointKind::Aligned, (-0.3, 0.0), (0.3, 0.0)),
        ],
    ];
    for _ in 0..8 {
        let count = 2 + (rng.next() * 4.0) as usize;
        let mut xs: Vec<f64> = (0..count).map(|_| rng.range(0.0, 1.0)).collect();
        xs.sort_by(f64::total_cmp);
        let points = xs
            .into_iter()
            .map(|x| {
                let kind = rng.kind();
                point(
                    x,
                    rng.range(0.0, 1.0),
                    kind,
                    (-rng.range(0.0, 0.5), rng.range(-0.3, 0.3)),
                    (rng.range(0.0, 0.5), rng.range(-0.3, 0.3)),
                )
            })
            .collect();
        sets.push(points);
    }
    sets
}

struct Cases(Vec<Value>);

impl Cases {
    fn push(&mut self, function: &str, input: Vec<Value>, output: Value) {
        self.0
            .push(json!({ "function": function, "input": input, "output": output }));
    }
}

fn curve_cases(cases: &mut Cases, rng: &mut Lcg) {
    for points in curve_sets(rng) {
        let mut xs: Vec<f64> = vec![-1.0, -0.0, 0.0, 1.0, 2.0, NAN, INF, -INF];
        xs.extend(points.iter().flat_map(|p| [p.x, p.x - 1e-9, p.x + 1e-9]));
        xs.extend((0..=20).map(|i| i as f64 / 20.0));
        xs.extend((0..10).map(|_| rng.range(-0.1, 1.1)));
        let points_value = Value::Array(points.iter().map(curve_point).collect());
        for x in xs {
            cases.push(
                "evaluateCurve",
                vec![points_value.clone(), num(x)],
                num(curve::evaluate_curve(&points, x)),
            );
        }
        let segments = curve::curve_segments(&points);
        cases.push(
            "curveSegments",
            vec![points_value.clone()],
            Value::Array(segments.iter().map(segment).collect()),
        );
        for s in segments {
            let segment_value = segment(&s);
            let mut xs = vec![
                s[0].x,
                s[3].x,
                (s[0].x + s[3].x) / 2.0,
                s[0].x - 0.1,
                s[3].x + 0.1,
                NAN,
            ];
            xs.extend((0..4).map(|_| rng.range(-0.1, 1.1)));
            for x in xs {
                cases.push(
                    "segmentParameter",
                    vec![segment_value.clone(), num(x)],
                    num(curve::segment_parameter(&s, x)),
                );
            }
            let mut ts = vec![0.0, 0.25, 0.5, 0.75, 1.0, -0.1, 1.1, NAN];
            ts.extend((0..4).map(|_| rng.range(0.0, 1.0)));
            for t in ts {
                cases.push(
                    "segmentPoint",
                    vec![segment_value.clone(), num(t)],
                    vec2(curve::segment_point(&s, t)),
                );
            }
        }
    }
}

fn ramp_cases(cases: &mut Cases, rng: &mut Lcg) {
    let modes_all = all_modes();
    let xs = [-0.5, -0.0, 0.3, 0.45, 0.6, 1.0, 1.5, NAN];
    for (_, stops) in stop_sets() {
        let stops_value = Value::Array(stops.iter().map(stop).collect());
        let sweep: &[f64] = if stops.len() < 2 { &[0.3] } else { &xs };
        for m in &modes_all {
            for &x in sweep {
                cases.push(
                    "evaluateRamp",
                    vec![stops_value.clone(), num(x), modes(*m)],
                    nums(&ramp::evaluate_ramp(&stops, x, *m)),
                );
            }
        }
        for space in 0..3 {
            let m = RampModes {
                interpolation: ramp::RAMP_LINEAR,
                space,
                hue: ramp::HUE_SHORTER,
            };
            cases.push(
                "convertStops",
                vec![stops_value.clone(), modes(m)],
                Value::Array(ramp::convert_stops(&stops, m).iter().map(stop).collect()),
            );
        }
    }
    for (name, stops) in stop_sets() {
        if name != "hue" && name != "greys" {
            continue;
        }
        for m in &modes_all {
            let converted = ramp::convert_stops(&stops, *m);
            let converted_value = Value::Array(converted.iter().map(stop).collect());
            for x in [-0.25, 0.1, 0.5, 0.9, 1.25] {
                cases.push(
                    "evaluateConverted",
                    vec![converted_value.clone(), num(x), modes(*m)],
                    nums(&ramp::evaluate_converted(&converted, x, *m)),
                );
            }
        }
    }

    let mut colour_list: Vec<Vec4> = vec![
        c4(0.0, 0.0, 0.0, 1.0),
        c4(1.0, 1.0, 1.0, 1.0),
        c4(-0.0, 0.0, 0.0, 1.0),
        c4(1.0, 0.0, 0.0, 1.0),
        c4(0.0, 1.0, 0.0, 0.5),
        c4(0.2, 0.2, 0.2, 1.0),
        c4(0.3, 0.6, 0.9, 1.0),
        c4(-0.1, 0.5, 2.0, 0.5),
        c4(4.0, 0.5, 0.1, 1.0),
        c4(0.0031308, 0.04045, 0.5, 1.0),
        c4(NAN, 0.5, 0.5, 1.0),
        c4(1e-7, 1e-7, 1e-7, 1.0),
    ];
    colour_list.extend((0..30).map(|_| {
        c4(
            rng.range(-0.2, 2.0),
            rng.range(-0.2, 2.0),
            rng.range(-0.2, 2.0),
            rng.range(0.0, 1.0),
        )
    }));
    for space in 0..3 {
        for color in &colour_list {
            cases.push(
                "rampToSpace",
                vec![nums(color), json!(space)],
                nums(&ramp::ramp_to_space(*color, space)),
            );
            cases.push(
                "rampFromSpace",
                vec![nums(color), json!(space)],
                nums(&ramp::ramp_from_space(*color, space)),
            );
        }
    }
    let hues = [-1.5, -0.25, 0.0, 0.1, 0.5, 0.9, 1.0, 1.25, NAN];
    let sats = [-0.1, 0.0, 0.5, 1.0, 1.5];
    let values = [-0.1, 0.0, 0.5, 1.0, 2.0];
    for space in [ramp::RAMP_HSV, ramp::RAMP_OKLCH] {
        for &a in &hues {
            for &b in &sats {
                for &c in &values {
                    let color = c4(a, b, c, 1.0);
                    cases.push(
                        "rampFromSpace",
                        vec![nums(&color), json!(space)],
                        nums(&ramp::ramp_from_space(color, space)),
                    );
                }
            }
        }
    }
    let deltas = [0.0, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0, -0.3, NAN];
    for mode in 0..4 {
        for &from in &deltas {
            for &to in &deltas {
                cases.push(
                    "hueDelta",
                    vec![num(from), num(to), json!(mode)],
                    num(ramp::hue_delta(from, to, mode)),
                );
            }
        }
    }
}

fn color_cases(cases: &mut Cases, rng: &mut Lcg) {
    for x in scalars(rng) {
        cases.push("srgbEncode", vec![num(x)], num(color::srgb_encode(x)));
        cases.push("srgbDecode", vec![num(x)], num(color::srgb_decode(x)));
    }
    let list = colours(rng);
    let spaces = [ColorSpace::Srgb, ColorSpace::DisplayP3];
    for c in &list {
        cases.push("encodeRgb", vec![rgb(*c)], rgb(color::encode_rgb(*c)));
        cases.push("decodeRgb", vec![rgb(*c)], rgb(color::decode_rgb(*c)));
        cases.push("rgbToHsv", vec![rgb(*c)], hsv(color::rgb_to_hsv(*c)));
        cases.push(
            "linearToOklch",
            vec![rgb(*c)],
            lch(color::linear_to_oklch(*c)),
        );
        for s in spaces {
            cases.push(
                "encodeIn",
                vec![rgb(*c), space(s)],
                rgb(color::encode_in(*c, s)),
            );
            cases.push(
                "decodeFrom",
                vec![rgb(*c), space(s)],
                rgb(color::decode_from(*c, s)),
            );
            cases.push(
                "toGamut",
                vec![rgb(*c), space(s)],
                rgb(color::to_gamut(*c, s)),
            );
            cases.push(
                "fromGamut",
                vec![rgb(*c), space(s)],
                rgb(color::from_gamut(*c, s)),
            );
            cases.push(
                "clipToGamut",
                vec![rgb(*c), space(s)],
                rgb(color::clip_to_gamut(*c, s)),
            );
            cases.push(
                "inGamut",
                vec![rgb(*c), space(s)],
                json!(color::in_gamut(*c, s)),
            );
        }
    }
    let hsv_hues = [-1.5, -0.25, 0.0, 0.1, 0.5, 0.99, 1.0, 1.75, 2.5, NAN];
    for &h in &hsv_hues {
        for s in [-0.2, 0.0, 0.5, 1.0, 1.3] {
            for v in [-0.1, 0.0, 0.5, 1.0, 1.5] {
                let c = Hsv { h, s, v };
                cases.push("hsvToRgb", vec![hsv(c)], rgb(color::hsv_to_rgb(c)));
            }
        }
    }
    for l in [-0.1, 0.0, 0.3, 0.7, 1.0, 1.2] {
        for c in [0.0, 0.1, 0.3, 0.5, 0.8] {
            for h in [0.0, 90.0, 180.0, 270.0, 359.5, -45.0, 720.0, NAN] {
                let value = Lch { l, c, h };
                cases.push(
                    "oklchToLinearUnmapped",
                    vec![lch(value)],
                    rgb(color::oklch_to_linear_unmapped(value)),
                );
                if c <= 0.5 {
                    for s in spaces {
                        cases.push(
                            "oklchToLinear",
                            vec![lch(value), space(s)],
                            rgb(color::oklch_to_linear(value, s)),
                        );
                    }
                }
            }
        }
    }
    let triples = [
        [0.6, 0.5, 0.7],
        [0.0, 0.0, 0.0],
        [-0.25, 1.2, 0.5],
        [0.5, 0.0, 1.0],
        [0.99, 0.3, 0.2],
        [1.5, 0.8, 0.9],
        [0.25, -0.1, 2.0],
        [0.2, 0.5, 0.0],
        [0.5, 0.1, 120.0],
        [0.7, 0.4, 30.0],
        [0.2, 0.3, 400.0],
        [1.0, 0.5, 10.0],
        [0.0, 0.2, 10.0],
        [0.5, 0.0, 0.0],
        [0.5, 0.3, NAN],
    ];
    let mut components: Vec<[f64; 3]> = triples.to_vec();
    components.extend((0..10).map(|_| {
        [
            rng.range(-0.2, 1.2),
            rng.range(-0.2, 1.2),
            rng.range(-0.2, 400.0),
        ]
    }));
    for m in ColorMode::ALL {
        for c in &components {
            cases.push(
                "colorToLinear",
                vec![mode(m), comps(*c)],
                rgb(color_to_linear(m, *c)),
            );
        }
        for c in &list {
            for turns in [0.0, 0.25, NAN] {
                cases.push(
                    "linearToColor",
                    vec![mode(m), rgb(*c), num(turns)],
                    comps(linear_to_color(m, *c, turns)),
                );
            }
        }
        for to in ColorMode::ALL {
            for c in &components {
                cases.push(
                    "convertColorMode",
                    vec![mode(m), mode(to), comps(*c)],
                    comps(convert_color_mode(m, to, *c)),
                );
            }
        }
    }
}

fn generate() -> Vec<Value> {
    let mut rng = Lcg(0x5eed_6a9e);
    let mut cases = Cases(Vec::new());
    curve_cases(&mut cases, &mut rng);
    ramp_cases(&mut cases, &mut rng);
    color_cases(&mut cases, &mut rng);
    cases.0
}

fn render(cases: &[Value]) -> String {
    let mut text = String::from("{\"cases\": [\n");
    for (i, case) in cases.iter().enumerate() {
        text.push_str(&serde_json::to_string(case).expect("cases serialise"));
        text.push_str(if i + 1 < cases.len() { ",\n" } else { "\n" });
    }
    text.push_str("]}\n");
    text
}

#[test]
fn fixture_matches_the_rust_functions() {
    let cases = generate();
    let path = fixture_path();
    if std::env::var("UPDATE_GRAPH_MATH").is_ok_and(|v| v == "1") {
        std::fs::create_dir_all(path.parent().expect("fixture folder")).expect("create folder");
        std::fs::write(&path, render(&cases)).expect("write fixture");
        return;
    }
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("missing {}: run with UPDATE_GRAPH_MATH=1", path.display()));
    let stored: Value = serde_json::from_str(&text).expect("fixture parses");
    let stored = stored["cases"].as_array().expect("fixture has cases");
    assert_eq!(
        stored.len(),
        cases.len(),
        "case count differs: run with UPDATE_GRAPH_MATH=1"
    );
    for (i, (have, want)) in stored.iter().zip(&cases).enumerate() {
        assert_eq!(have, want, "case {i} differs: run with UPDATE_GRAPH_MATH=1");
    }
}
