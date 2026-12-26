//! The Curve node.

use crate::curve::{
    CurvePoint, DEGENERATE_COEFFICIENT, ROOT_TOLERANCE, curve_segments, linear_curve,
};
use crate::types::{
    InputControl, NodeCategory, NodeData, NodeDescriptor, NodeInputDef, NodeOutputDef, NodeParam,
    NodeWidget, WgslCtx, WgslType,
};

use super::builders::{FLOATS, float_values};

const SEGMENT_FN: &str = "curveSegment";
const COMPONENTS: [&str; 4] = ["x", "y", "z", "w"];

const PARAM_FN: &str = "curveParam";
const ROOT_FN: &str = "curveRoot";
const CBRT_FN: &str = "curveCbrt";
const LOCAL_FN: &str = "curveLocal";

/// The segment's parameter at `x`, solved in closed form with the branches of
/// `graph_math::curve::segment_parameter`. Packed as `a` = (start, first
/// control) and `b` = (second control, end).
fn param_source() -> String {
    format!(
        "fn {ROOT_FN}(t: f32, guess: f32, best: f32) -> f32 {{
  let ok = t >= -{ROOT_TOLERANCE:?} && t <= 1.0 + {ROOT_TOLERANCE:?};
  let c = clamp(t, 0.0, 1.0);
  return select(best, c, ok && (best < 0.0 || abs(c - guess) < abs(best - guess)));
}}

fn {PARAM_FN}(x: f32, a: vec4f, b: vec4f) -> f32 {{
  let p0x = a.x;
  let c0x = a.z;
  let c1x = b.x;
  let p1x = b.z;
  if (p1x <= p0x) {{ return 0.5; }}
  // Solved from the end nearer x, as `segment_parameter` does.
  let reversed = p1x - x < x - p0x;
  let t = {LOCAL_FN}(
    x,
    select(p0x, p1x, reversed),
    select(c0x, c1x, reversed),
    select(c1x, c0x, reversed),
    select(p1x, p0x, reversed),
  );
  return select(t, 1.0 - t, reversed);
}}

/// `{PARAM_FN}` for a segment with p0x < p1x, solved from its start.
fn {LOCAL_FN}(x: f32, p0x: f32, c0x: f32, c1x: f32, p1x: f32) -> f32 {{
  let guess = clamp((x - p0x) / (p1x - p0x), 0.0, 1.0);
  let e1 = c0x - p0x;
  let e2 = c1x - c0x;
  let e3 = p1x - c1x;
  let k0 = p0x - x;
  let k1 = 3.0 * e1;
  let k2 = 3.0 * (e2 - e1);
  let k3 = e1 - 2.0 * e2 + e3;
  let threshold = {DEGENERATE_COEFFICIENT:?} * max(max(abs(k0), abs(k1)), max(abs(k2), abs(k3)));
  var best = -1.0;
  if (abs(k3) > threshold) {{
    let c2 = k2 / (3.0 * k3);
    let c1 = k1 / (3.0 * k3);
    let c0 = k0 / k3;
    let d0 = c1 - c2 * c2;
    let d1 = c0 - c1 * c2;
    let d2 = c2 * c0 - c1 * c1;
    let d = 4.0 * d0 * d2 - d1 * d1;
    let de = d1 - 2.0 * c2 * d0;
    let sqrt_neg_d0 = sqrt(max(-d0, 0.0));
    if (d < 0.0) {{
      // The product of the two cube roots is -d0, so the second one is
      // -d0 / u: the sum then never subtracts nearly equal numbers.
      let sq = sqrt(-0.25 * d);
      let r = -0.5 * de;
      let u = {CBRT_FN}(r + select(sq, -sq, r < 0.0));
      best = {ROOT_FN}(u - d0 / u - c2, guess, best);
    }} else if (d == 0.0) {{
      let t1 = sqrt_neg_d0 * select(1.0, -1.0, de < 0.0);
      best = {ROOT_FN}(t1 - c2, guess, best);
      best = {ROOT_FN}(-2.0 * t1 - c2, guess, best);
    }} else {{
      let th = atan2(sqrt(d), -de) / 3.0;
      let cs = cos(th);
      let ss3 = sin(th) * sqrt(3.0);
      let t = 2.0 * sqrt_neg_d0;
      var r = vec3f(t * cs - c2, t * 0.5 * (-cs + ss3) - c2, t * 0.5 * (-cs - ss3) - c2);
      // The root nearest zero is a difference of nearly equal numbers; Vieta's
      // product of the roots (-c0) gives it from the other two instead.
      let a = abs(r);
      var i = 2;
      var j = 0;
      var k = 1;
      if (a.x <= a.y && a.x <= a.z) {{
        i = 0;
        j = 1;
        k = 2;
      }} else if (a.y <= a.z) {{
        i = 1;
        j = 0;
        k = 2;
      }}
      let product = r[j] * r[k];
      if (product != 0.0) {{ r[i] = -c0 / product; }}
      best = {ROOT_FN}(r.x, guess, best);
      best = {ROOT_FN}(r.y, guess, best);
      best = {ROOT_FN}(r.z, guess, best);
    }}
  }} else if (abs(k2) > threshold) {{
    let sc0 = k0 / k2;
    let sc1 = k1 / k2;
    let arg = sc1 * sc1 - 4.0 * sc0;
    if (arg == 0.0) {{
      best = {ROOT_FN}(-0.5 * sc1, guess, best);
    }} else if (arg > 0.0) {{
      let root1 = -0.5 * (sc1 + select(sqrt(arg), -sqrt(arg), sc1 < 0.0));
      best = {ROOT_FN}(root1, guess, best);
      best = {ROOT_FN}(sc0 / root1, guess, best);
    }}
  }} else if (abs(k1) > threshold) {{
    best = {ROOT_FN}(-k0 / k1, guess, best);
  }}
  return select(best, guess, best < 0.0);
}}

/// Real cube root, defined as 0 at 0.
fn {CBRT_FN}(v: f32) -> f32 {{
  return sign(v) * pow(max(abs(v), 1e-30), 1.0 / 3.0);
}}"
    )
}

/// y at `x` on a Bezier segment packed as `a` and `b`, as in `param_source`.
fn segment_source() -> String {
    format!(
        "fn {SEGMENT_FN}(x: f32, a: vec4f, b: vec4f) -> f32 {{
  let p0 = a.xy;
  let c0 = a.zw;
  let c1 = b.xy;
  let p1 = b.zw;
  let t = {PARAM_FN}(x, a, b);
  let u = 1.0 - t;
  return u * u * u * p0.y + 3.0 * u * u * t * c0.y + 3.0 * u * t * t * c1.y + t * t * t * p1.y;
}}"
    )
}

/// y at `x` on a curve of `count` segments, flat past its ends. A segment is
/// selected for `x < end`, so x at or past the last point is read off the
/// point itself and never reaches the solver, whose root at an end is
/// unstable on some GPUs.
fn curve_source(name: &str, count: usize) -> String {
    let size = 2 * count;
    let last = size - 1;
    format!(
        "fn {name}(x: f32, segments: array<vec4f, {size}>) -> f32 {{
  var s = segments;
  if (x <= s[0].x) {{ return s[0].y; }}
  for (var i = 0; i < {count}; i++) {{
    if (x < s[2 * i + 1].z) {{ return {SEGMENT_FN}(x, s[2 * i], s[2 * i + 1]); }}
  }}
  return s[{last}].w;
}}"
    )
}

/// The numbers of the curve the shader reads: each segment's coordinates packed as in
/// `param_source`, or a curve of one point's level. The descriptor lists them and the WGSL asks
/// for each by its key, so what a uniform holds is what the node's data gives.
fn curve_params(points: &[CurvePoint]) -> Vec<NodeParam> {
    let param = |key: String, value: [f64; 4]| NodeParam {
        key,
        value: value.to_vec(),
    };
    let segments = curve_segments(points);
    if segments.is_empty() {
        return vec![NodeParam {
            key: "level".to_owned(),
            value: vec![points.first().map_or(0.0, |p| p.y)],
        }];
    }
    segments
        .iter()
        .enumerate()
        .flat_map(|(i, [p0, c0, c1, p1])| {
            [
                param(format!("segment{i}a"), [p0.x, p0.y, c0.x, c0.y]),
                param(format!("segment{i}b"), [c1.x, c1.y, p1.x, p1.y]),
            ]
        })
        .collect()
}

/// The curve a node draws: its own, or the identity before one is drawn.
fn curve_of(data: &NodeData) -> Vec<CurvePoint> {
    data.curve.clone().unwrap_or_else(linear_curve)
}

pub(super) fn curve_node() -> NodeDescriptor {
    build_curve_descriptor(&NodeData::default())
}

/// Maps each component of a value through the curve drawn on the node, mixed
/// with the value by a factor (past 1, the mapping is exaggerated).
pub(super) fn build_curve_descriptor(data: &NodeData) -> NodeDescriptor {
    let mut defaults = float_values([("factor", 1.0), ("value", 0.0)]);
    defaults.curve = Some(linear_curve());
    let mut d = NodeDescriptor::new("curve", "Curve", NodeCategory::Math)
        .aliases(&[
            "Float Curve",
            "Vector Curves",
            "RGB Curves",
            "Curves",
            "Tone Curve",
            "Lookup",
            "Easing",
            "Ease",
        ])
        .inputs(vec![
            NodeInputDef::new("factor", "factor", &[WgslType::F32]).control(InputControl::Number {
                min: Some(0.0),
                max: None,
                soft_min: None,
                soft_max: Some(1.0),
                compiled: false,
            }),
            NodeInputDef::new("value", "value", FLOATS),
        ])
        .outputs(vec![NodeOutputDef::new("result", "result", WgslType::F32)])
        .primary("value")
        .params(curve_params(&curve_of(data)))
        .defaults(defaults)
        .cpu(|ctx| {
            let points = curve_of(ctx.data);
            let factor = ctx.input("factor").first().copied().unwrap_or(0.0);
            let value = ctx.input("value");
            super::cpu::result(frame_ir::curve_map(
                &points,
                factor,
                &value,
                ctx.output_type.into(),
            ))
        })
        .wgsl(|ctx| {
            let points = curve_of(ctx.data);
            let segments = curve_segments(&points);
            let params = curve_params(&points);
            let param = |ctx: &mut WgslCtx<'_>, key: &str| {
                let value = params
                    .iter()
                    .find(|p| p.key == key)
                    .map(|p| p.value.as_slice());
                ctx.param(key, value.unwrap_or(&[0.0]))
            };
            let value = format!("{}_value", ctx.var_name);
            let mut lines = vec![format!("let {value} = {};", ctx.promote_input("value"))];
            let map: Box<dyn Fn(&str) -> String> = if segments.is_empty() {
                let level = param(ctx, "level");
                Box::new(move |_| level.clone())
            } else {
                ctx.define_fn(PARAM_FN, &param_source());
                ctx.define_fn(SEGMENT_FN, &segment_source());
                let name = format!("curve{}", segments.len());
                ctx.define_fn(&name, &curve_source(&name, segments.len()));
                let mut packed = Vec::new();
                for i in 0..segments.len() {
                    packed.push(param(ctx, &format!("segment{i}a")));
                    packed.push(param(ctx, &format!("segment{i}b")));
                }
                let array = format!("{}_segments", ctx.var_name);
                lines.push(format!(
                    "let {array} = array<vec4f, {}>({});",
                    packed.len(),
                    packed.join(", ")
                ));
                Box::new(move |x| format!("{name}({x}, {array})"))
            };
            let ty = ctx.output_type;
            let n = ty.components();
            let mapped = if n == 1 {
                map(&value)
            } else {
                let each: Vec<String> = COMPONENTS[..n]
                    .iter()
                    .map(|c| map(&format!("{value}.{c}")))
                    .collect();
                format!("{}({})", ty.wgsl_name(), each.join(", "))
            };
            let factor = ctx.promote_input("factor");
            lines.push(format!(
                "let {} = mix({value}, {mapped}, {factor});",
                ctx.var_name
            ));
            lines
        });
    d.widget = Some(NodeWidget::Curve);
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve::{
        CurvePoint, CurvePointKind, CurveSegment, Vec2, curve_segments, segment_parameter,
        segment_point,
    };
    use crate::testing::validate_wgsl;

    /// A packed segment as `param_source` takes it: (start, first control), (second control, end).
    type Packed = [[f32; 4]; 2];

    /// A line-by-line f32 transcription of `param_source`, for checking its maths.
    fn wgsl_sign(v: f32) -> f32 {
        if v > 0.0 {
            1.0
        } else if v < 0.0 {
            -1.0
        } else {
            0.0
        }
    }

    fn wgsl_cbrt(v: f32) -> f32 {
        wgsl_sign(v) * v.abs().max(1e-30).powf(1.0 / 3.0)
    }

    fn wgsl_root(t: f32, guess: f32, best: f32) -> f32 {
        let tolerance = ROOT_TOLERANCE as f32;
        let ok = t >= -tolerance && t <= 1.0 + tolerance;
        let c = t.clamp(0.0, 1.0);
        if ok && (best < 0.0 || (c - guess).abs() < (best - guess).abs()) {
            c
        } else {
            best
        }
    }

    fn wgsl_param(x: f32, a: [f32; 4], b: [f32; 4]) -> f32 {
        let (p0x, c0x, c1x, p1x) = (a[0], a[2], b[0], b[2]);
        if p1x <= p0x {
            return 0.5;
        }
        let reversed = p1x - x < x - p0x;
        let pick = |s: f32, r: f32| if reversed { r } else { s };
        let (q0x, qc0x, qc1x, q1x) = (
            pick(p0x, p1x),
            pick(c0x, c1x),
            pick(c1x, c0x),
            pick(p1x, p0x),
        );
        let t = wgsl_local(x, q0x, qc0x, qc1x, q1x);
        if reversed { 1.0 - t } else { t }
    }

    fn wgsl_local(x: f32, p0x: f32, c0x: f32, c1x: f32, p1x: f32) -> f32 {
        let guess = ((x - p0x) / (p1x - p0x)).clamp(0.0, 1.0);
        let (e1, e2, e3) = (c0x - p0x, c1x - c0x, p1x - c1x);
        let (k0, k1, k2, k3) = (p0x - x, 3.0 * e1, 3.0 * (e2 - e1), e1 - 2.0 * e2 + e3);
        let threshold =
            DEGENERATE_COEFFICIENT as f32 * k0.abs().max(k1.abs()).max(k2.abs()).max(k3.abs());
        let mut best = -1.0;
        if k3.abs() > threshold {
            let c2 = k2 / (3.0 * k3);
            let c1 = k1 / (3.0 * k3);
            let c0 = k0 / k3;
            let d0 = c1 - c2 * c2;
            let d1 = c0 - c1 * c2;
            let d2 = c2 * c0 - c1 * c1;
            let d = 4.0 * d0 * d2 - d1 * d1;
            let de = d1 - 2.0 * c2 * d0;
            let sqrt_neg_d0 = (-d0).max(0.0).sqrt();
            if d < 0.0 {
                let sq = (-0.25 * d).sqrt();
                let r = -0.5 * de;
                let u = wgsl_cbrt(r + if r < 0.0 { -sq } else { sq });
                best = wgsl_root(u - d0 / u - c2, guess, best);
            } else if d == 0.0 {
                let t1 = sqrt_neg_d0 * if de < 0.0 { -1.0 } else { 1.0 };
                best = wgsl_root(t1 - c2, guess, best);
                best = wgsl_root(-2.0 * t1 - c2, guess, best);
            } else {
                let th = d.sqrt().atan2(-de) / 3.0;
                let (cs, ss3) = (th.cos(), th.sin() * 3.0_f32.sqrt());
                let t = 2.0 * sqrt_neg_d0;
                let mut r = [
                    t * cs - c2,
                    t * 0.5 * (-cs + ss3) - c2,
                    t * 0.5 * (-cs - ss3) - c2,
                ];
                let a = [r[0].abs(), r[1].abs(), r[2].abs()];
                let (i, j, k) = if a[0] <= a[1] && a[0] <= a[2] {
                    (0, 1, 2)
                } else if a[1] <= a[2] {
                    (1, 0, 2)
                } else {
                    (2, 0, 1)
                };
                let product = r[j] * r[k];
                if product != 0.0 {
                    r[i] = -c0 / product;
                }
                for root in r {
                    best = wgsl_root(root, guess, best);
                }
            }
        } else if k2.abs() > threshold {
            let sc0 = k0 / k2;
            let sc1 = k1 / k2;
            let arg = sc1 * sc1 - 4.0 * sc0;
            if arg == 0.0 {
                best = wgsl_root(-0.5 * sc1, guess, best);
            } else if arg > 0.0 {
                let signed = if sc1 < 0.0 { -arg.sqrt() } else { arg.sqrt() };
                let root1 = -0.5 * (sc1 + signed);
                best = wgsl_root(root1, guess, best);
                best = wgsl_root(sc0 / root1, guess, best);
            }
        } else if k1.abs() > threshold {
            best = wgsl_root(-k0 / k1, guess, best);
        }
        if best < 0.0 { guess } else { best }
    }

    fn wgsl_segment(x: f32, a: [f32; 4], b: [f32; 4]) -> f32 {
        let (p0, c0, c1, p1) = ([a[0], a[1]], [a[2], a[3]], [b[0], b[1]], [b[2], b[3]]);
        let t = wgsl_param(x, a, b);
        let u = 1.0 - t;
        u * u * u * p0[1] + 3.0 * u * u * t * c0[1] + 3.0 * u * t * t * c1[1] + t * t * t * p1[1]
    }

    /// `curve_source` for a curve of the packed segments.
    fn wgsl_curve(segments: &[Packed], x: f32) -> f32 {
        let first = segments[0][0];
        if x <= first[0] {
            return first[1];
        }
        for [a, b] in segments {
            if x < b[2] {
                return wgsl_segment(x, *a, *b);
            }
        }
        segments[segments.len() - 1][1][3]
    }

    fn pack(segment: &CurveSegment) -> Packed {
        let f = |v: Vec2| [v.x as f32, v.y as f32];
        let [p0, c0, c1, p1] = segment.map(f);
        [[p0[0], p0[1], c0[0], c0[1]], [c1[0], c1[1], p1[0], p1[1]]]
    }

    /// The segment as the GPU sees it: its coordinates rounded to f32.
    fn rounded(segment: &CurveSegment) -> CurveSegment {
        let [a, b] = pack(segment);
        let v = |x: f32, y: f32| Vec2::new(f64::from(x), f64::from(y));
        [v(a[0], a[1]), v(a[2], a[3]), v(b[0], b[1]), v(b[2], b[3])]
    }

    fn cpu_curve(segments: &[CurveSegment], x: f64) -> f64 {
        if x <= segments[0][0].x {
            return segments[0][0].y;
        }
        for segment in segments {
            if x < segment[3].x {
                return segment_point(segment, segment_parameter(segment, x)).y;
            }
        }
        segments[segments.len() - 1][3].y
    }

    struct Rng(u64);

    impl Rng {
        fn unit(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }

        fn sorted_xs(&mut self) -> [f64; 4] {
            let mut xs = [self.unit(), self.unit(), self.unit(), self.unit()];
            xs.sort_by(f64::total_cmp);
            xs
        }
    }

    /// Segments covering the flat, steep, coincident, linear and random cases.
    fn segment_cases(rng: &mut Rng) -> Vec<CurveSegment> {
        let v = |x: f64, y: f64| Vec2::new(x, y);
        let mut cases = vec![
            [
                v(0.0, 0.0),
                v(1.0 / 3.0, 1.0 / 3.0),
                v(2.0 / 3.0, 2.0 / 3.0),
                v(1.0, 1.0),
            ],
            [v(0.0, 0.5), v(0.3, 0.5), v(0.6, 0.5), v(1.0, 0.5)],
            [v(0.2, 0.0), v(0.2, 0.0), v(0.2, 1.0), v(0.2, 1.0)],
            [v(0.5, 0.0), v(0.5, 1.0), v(0.5, 0.0), v(0.5, 1.0)],
            [v(0.0, 0.0), v(0.0, 0.0), v(1.0, 1.0), v(1.0, 1.0)],
            [v(0.0, 0.0), v(1.0, 0.0), v(0.0, 1.0), v(1.0, 1.0)],
            [v(0.0, 1.0), v(0.0, 1.0), v(0.0, 0.0), v(0.0, 0.0)],
            [v(0.4, 0.2), v(0.4, 0.2), v(0.4, 0.2), v(0.9, 0.7)],
        ];
        for _ in 0..40 {
            let x0 = rng.unit() * 0.9;
            let span = 1e-5 + rng.unit() * 1e-3;
            let (y0, y1) = (rng.unit(), rng.unit());
            cases.push([
                v(x0, y0),
                v(x0 + span * rng.unit(), rng.unit()),
                v(x0 + span * rng.unit(), rng.unit()),
                v(x0 + span, y1),
            ]);
        }
        for _ in 0..3000 {
            let xs = rng.sorted_xs();
            let mut ys = [rng.unit(), rng.unit(), rng.unit(), rng.unit()];
            if rng.unit() < 0.1 {
                ys = [ys[0]; 4];
            }
            let mut c = [
                v(xs[0], ys[0]),
                v(xs[1], ys[1]),
                v(xs[2], ys[2]),
                v(xs[3], ys[3]),
            ];
            match (rng.unit() * 4.0) as u32 {
                0 => c[1] = c[0],
                1 => c[2] = c[3],
                2 => c[2] = c[1],
                _ => {}
            }
            cases.push(c);
        }
        cases
    }

    /// The x samples over a segment: its ends, a grid and random interior points.
    fn samples(rng: &mut Rng, start: f64, end: f64) -> Vec<f64> {
        let mut xs: Vec<f64> = (0..=64)
            .map(|i| start + (end - start) * f64::from(i) / 64.0)
            .collect();
        xs.extend((0..16).map(|_| start + (end - start) * rng.unit()));
        xs
    }

    #[test]
    fn the_emitted_solve_is_valid_wgsl() {
        validate_wgsl(&format!("{}\n{}", param_source(), segment_source()));
    }

    #[test]
    fn the_wgsl_solve_matches_the_cpu_closed_form_on_every_segment() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let mut worst: f64 = 0.0;
        for points in segment_cases(&mut rng) {
            let segment = rounded(&points);
            let [a, b] = pack(&points);
            for x in samples(&mut rng, segment[0].x, segment[3].x) {
                let x = x as f32;
                let cpu = segment_point(&segment, segment_parameter(&segment, f64::from(x))).y;
                let gpu = f64::from(wgsl_segment(x, a, b));
                worst = worst.max((cpu - gpu).abs());
            }
        }
        // Near-quadratic segments, whose normalised cubic term is about 1/240
        // of the quadratic one, lose about eps * 240 to cancellation in the
        // closed form, so their parameter (and so y) is off by up to ~1.7e-5.
        assert!(worst < 2e-5, "max error {worst}");
    }

    #[test]
    fn the_wgsl_curve_matches_the_cpu_curve_on_random_and_preset_curves() {
        let mut rng = Rng(0x2545_f491_4f6c_dd1d);
        let mut curves: Vec<Vec<CurvePoint>> = crate::curve::curve_presets()
            .into_iter()
            .map(|p| p.points)
            .collect();
        for _ in 0..400 {
            let n = 2 + (rng.unit() * 4.0) as usize;
            let mut xs: Vec<f64> = (0..n).map(|_| rng.unit()).collect();
            xs.sort_by(f64::total_cmp);
            let points = xs
                .into_iter()
                .map(|x| CurvePoint {
                    x,
                    y: rng.unit(),
                    kind: CurvePointKind::Free,
                    left: Vec2::new(-rng.unit() * 0.5, rng.unit() - 0.5),
                    right: Vec2::new(rng.unit() * 0.5, rng.unit() - 0.5),
                })
                .collect();
            curves.push(points);
        }
        let mut worst: f64 = 0.0;
        for points in curves {
            let segments: Vec<CurveSegment> = curve_segments(&points).iter().map(rounded).collect();
            if segments.is_empty() {
                continue;
            }
            let packed: Vec<Packed> = segments.iter().map(pack).collect();
            let samples = (0..=200)
                .map(|i| f64::from(i) / 200.0)
                .chain(segments.iter().flat_map(|s| [s[0].x, s[3].x]));
            for x in samples {
                let x = x as f32;
                let cpu = cpu_curve(&segments, f64::from(x));
                let gpu = f64::from(wgsl_curve(&packed, x));
                worst = worst.max((cpu - gpu).abs());
            }
        }
        assert!(worst < 1e-5, "max error {worst}");
    }

    /// At the last point the curve is that point's y, exactly, on the WGSL and
    /// CPU curves alike: the endpoint is read off the point, not solved for.
    #[test]
    fn the_curve_is_exact_at_its_last_point() {
        let mut curves: Vec<Vec<CurvePoint>> = crate::curve::curve_presets()
            .into_iter()
            .map(|p| p.points)
            .collect();
        curves.push(linear_curve());
        for points in curves {
            let segments: Vec<CurveSegment> = curve_segments(&points).iter().map(rounded).collect();
            let Some(last) = segments.last() else {
                continue;
            };
            let packed: Vec<Packed> = segments.iter().map(pack).collect();
            let (x, y) = (last[3].x, last[3].y);
            assert_eq!(wgsl_curve(&packed, x as f32), y as f32, "WGSL at {x}");
            assert_eq!(cpu_curve(&segments, x), y, "CPU at {x}");
            assert_eq!(
                wgsl_curve(&packed, x as f32 + 0.5),
                y as f32,
                "WGSL past {x}"
            );
            assert_eq!(cpu_curve(&segments, x + 0.5), y, "CPU past {x}");
        }
    }
}
