//! Helpers for the CPU implementations of nodes. Each node computes in f64
//! and rounds its result to the WGSL type of the output: f32 rounds, float to
//! integer conversions saturate (NaN gives 0), and integer arithmetic wraps.
//! Rounding once per node, from f64, is at least as accurate as the GPU's f32
//! steps, so results agree with it to within f32 precision, not bit for bit.

use std::collections::BTreeMap;

use super::{FALLBACK, FALLBACK_DEFAULT, FALLBACK_VALUE};
use crate::graph::REROUTE;
use crate::types::{CpuCtx, CpuFn, InputValue, ScalarKind, Value, WgslType};
use std::sync::Arc;

/// Components of the widest node input.
const MAX_ARGS: usize = 4;

/// Component-wise `f`, a single component standing for all of them.
pub fn zip(values: &[Value], f: impl Fn(&[f64]) -> f64) -> Value {
    let width = values.iter().map(Vec::len).max().unwrap_or(0);
    let count = values.len().min(MAX_ARGS);
    (0..width)
        .map(|i| {
            let mut args = [0.0; MAX_ARGS];
            for (slot, v) in args.iter_mut().zip(values) {
                let at = if v.len() == 1 { 0 } else { i };
                *slot = v.get(at).copied().unwrap_or(0.0);
            }
            f(&args[..count])
        })
        .collect()
}

/// A value with `width` components, a single one standing for all of them.
pub fn fit(value: &[f64], width: usize) -> Value {
    if value.len() == 1 {
        return vec![value[0]; width];
    }
    (0..width)
        .map(|i| value.get(i).copied().unwrap_or(0.0))
        .collect()
}

/// An integer result of kind `kind`, wrapped to its 32 bits.
fn wrap_int(kind: ScalarKind, n: i64) -> f64 {
    match kind {
        ScalarKind::U32 => f64::from(n as u32),
        _ => f64::from(n as i32),
    }
}

/// The low 32 bits of `n` truncated. Integers wrap, so a value out of range
/// keeps its low bits; NaN and the infinities have none and give 0.
fn low_bits(n: f64) -> u32 {
    if !n.is_finite() {
        return 0;
    }
    n.trunc().rem_euclid(4_294_967_296.0) as u32
}

/// A number as a value of `kind`, as an arithmetic result is: f32s round,
/// integers wrap.
pub fn as_kind(kind: ScalarKind, n: f64) -> f64 {
    match kind {
        ScalarKind::I32 => f64::from(low_bits(n) as i32),
        ScalarKind::U32 => f64::from(low_bits(n)),
        ScalarKind::Bool => f64::from(u8::from(n != 0.0)),
        ScalarKind::F32 => f64::from(n as f32),
    }
}

/// A value of type `from` as `to`, the way WGSL's conversion constructors
/// take it: an f32 saturates to an integer, and an integer reinterprets the
/// other integer's bits. Converting by the source type is what makes
/// `to-uint(-1)` the top u32.
pub fn convert(value: &[f64], from: WgslType, to: WgslType) -> Value {
    let (source, kind) = (from.kind(), to.kind());
    fit(value, to.components())
        .into_iter()
        .map(|n| match (kind, source) {
            (ScalarKind::I32, ScalarKind::F32) => f64::from(n as i32),
            (ScalarKind::U32, ScalarKind::F32) => f64::from(n as u32),
            _ => as_kind(kind, n),
        })
        .collect()
}

/// The value an unlinked input holds, as `ty`.
pub fn stored_value(stored: Option<&InputValue>, ty: WgslType) -> Value {
    let components: Vec<f64> = (0..ty.components())
        .map(|i| stored.map_or(0.0, |v| v.component(i)))
        .collect();
    coerce(&components, ty)
}

/// A value as `ty`: its width and kind.
pub fn coerce(value: &[f64], ty: WgslType) -> Value {
    let kind = ty.kind();
    fit(value, ty.components())
        .into_iter()
        .map(|n| as_kind(kind, n))
        .collect()
}

/// WGSL's `round`: halves go to the even neighbour.
pub fn round_half_even(n: f64) -> f64 {
    n.round_ties_even()
}

/// WGSL's `sign`: +0 for either zero, as the TS CPU gives (WGSL does not keep the sign of zero).
pub fn sign(n: f64) -> f64 {
    if n == 0.0 { 0.0 } else { n.signum() }
}

/// `Math.min`: a NaN operand gives NaN, and -0 is below +0. WGSL leaves NaN
/// undefined; the TS CPU is the reference here.
pub fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() { a } else { b }
    } else if a < b {
        a
    } else {
        b
    }
}

/// `Math.max`, with the same NaN and zero rules as [`js_min`].
pub fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_positive() { a } else { b }
    } else if a > b {
        a
    } else {
        b
    }
}

/// JavaScript's `**`, which the TS CPU computes: a NaN exponent gives NaN, and
/// so does ±1 to an infinite power, where C and Rust's `powf` give 1.
pub fn js_pow(a: f64, b: f64) -> f64 {
    if b == 0.0 {
        1.0
    } else if b.is_nan() || (a.abs() == 1.0 && b.is_infinite()) {
        f64::NAN
    } else {
        a.powf(b)
    }
}

fn is_integer(ty: WgslType) -> bool {
    matches!(ty.kind(), ScalarKind::I32 | ScalarKind::U32)
}

/// The outputs of a node with one, `result`.
pub fn result(value: Value) -> BTreeMap<String, Value> {
    BTreeMap::from([("result".to_owned(), value)])
}

pub fn output(id: &str, value: Value) -> BTreeMap<String, Value> {
    BTreeMap::from([(id.to_owned(), value)])
}

/// A node computing `f` of each component of `e`, giving `result`.
pub fn unary_cpu(f: impl Fn(f64) -> f64 + Send + Sync + 'static) -> CpuFn {
    unary_int_cpu(f, None)
}

/// As [`unary_cpu`], with integer outputs computed by `integer` on wrapping 32-bit values.
pub fn unary_int_cpu(
    f: impl Fn(f64) -> f64 + Send + Sync + 'static,
    integer: Option<fn(i64) -> i64>,
) -> CpuFn {
    Arc::new(move |ctx: &CpuCtx<'_>| {
        let ty = ctx.output_type;
        let mapped: Value = match integer.filter(|_| is_integer(ty)) {
            Some(g) => ctx
                .input("e")
                .into_iter()
                .map(|n| wrap_int(ty.kind(), g(n as i64)))
                .collect(),
            None => ctx.input("e").into_iter().map(&f).collect(),
        };
        result(coerce(&mapped, ty))
    })
}

/// A node folding its `operands` by `f`; integers use `integer` where given, which wraps.
pub fn variadic_cpu(
    f: impl Fn(f64, f64) -> f64 + Send + Sync + 'static,
    integer: Option<fn(i64, i64) -> i64>,
) -> CpuFn {
    Arc::new(move |ctx: &CpuCtx<'_>| {
        let ty = ctx.output_type;
        let op = |a: f64, b: f64| match integer.filter(|_| is_integer(ty)) {
            Some(g) => wrap_int(ty.kind(), g(a as i64, b as i64)),
            None => f(a, b),
        };
        let operands = ctx.operands("operands");
        let mut rest = operands.iter();
        let first = rest.next().map_or_else(|| vec![0.0], Clone::clone);
        let folded = rest.fold(coerce(&first, ty), |a, b| {
            coerce(&zip(&[a, b.clone()], |n| op(n[0], n[1])), ty)
        });
        result(folded)
    })
}

/// A node computing `f` of the components of two inputs, giving `result`;
/// integers use `integer` where given, which wraps.
pub fn binary_cpu(
    a: &str,
    b: &str,
    f: impl Fn(f64, f64) -> f64 + Send + Sync + 'static,
    integer: Option<fn(i64, i64) -> i64>,
) -> CpuFn {
    let (a, b) = (a.to_owned(), b.to_owned());
    Arc::new(move |ctx: &CpuCtx<'_>| {
        let ty = ctx.output_type;
        let op = |n: &[f64]| match integer.filter(|_| is_integer(ty)) {
            Some(g) => wrap_int(ty.kind(), g(n[0] as i64, n[1] as i64)),
            None => f(n[0], n[1]),
        };
        result(coerce(&zip(&[ctx.input(&a), ctx.input(&b)], op), ty))
    })
}

/// A node computing `f` of the components of its inputs, in order, giving `result`.
pub fn nary_cpu(ids: &[&str], f: impl Fn(&[f64]) -> f64 + Send + Sync + 'static) -> CpuFn {
    let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
    Arc::new(move |ctx: &CpuCtx<'_>| {
        let values: Vec<Value> = ids.iter().map(|id| ctx.input(id)).collect();
        result(coerce(&zip(&values, &f), ctx.output_type))
    })
}

fn setting<'a>(ctx: &'a CpuCtx<'_>, key: &str, default: &'a str) -> &'a str {
    ctx.data.settings.get(key).map_or(default, String::as_str)
}

/// The CPU implementation of a node type with fixed sockets.
pub(super) fn standard_cpu(type_id: &str) -> Option<CpuFn> {
    let f: CpuFn = match type_id {
        "sin" => unary_cpu(f64::sin),
        "cos" => unary_cpu(f64::cos),
        "tan" => unary_cpu(f64::tan),
        "atan" => unary_cpu(f64::atan),
        "floor" => unary_cpu(f64::floor),
        "ceil" => unary_cpu(f64::ceil),
        "fract" => unary_cpu(|n| n - n.floor()),
        "round" => unary_cpu(round_half_even),
        "sqrt" => unary_cpu(f64::sqrt),
        "log" => unary_cpu(f64::ln),
        "exp" => unary_cpu(f64::exp),
        "abs" => unary_int_cpu(f64::abs, Some(i64::abs)),
        "sign" => unary_cpu(sign),
        "negate" => unary_int_cpu(|n| -n, Some(i64::wrapping_neg)),
        "add" => variadic_cpu(|a, b| a + b, Some(i64::wrapping_add)),
        "mul" => variadic_cpu(|a, b| a * b, Some(i64::wrapping_mul)),
        "min" => variadic_cpu(js_min, None),
        "max" => variadic_cpu(js_max, None),
        "sub" => binary_cpu("a", "b", |a, b| a - b, Some(i64::wrapping_sub)),
        // Division by zero gives 0, as the TS safeDiv helper does. Integer
        // division truncates, and i32 MIN / -1 wraps back to MIN.
        "div" => binary_cpu(
            "a",
            "b",
            |a, b| if b == 0.0 { 0.0 } else { a / b },
            Some(|a: i64, b: i64| if b == 0 { 0 } else { a.wrapping_div(b) }),
        ),
        "mod" => binary_cpu(
            "a",
            "b",
            |a, b| if b == 0.0 { 0.0 } else { a % b },
            Some(|a: i64, b: i64| if b == 0 { 0 } else { a.wrapping_rem(b) }),
        ),
        "pow" => binary_cpu("e1", "e2", js_pow, None),
        "step" => binary_cpu("e1", "e2", |edge, x| f64::from(u8::from(x >= edge)), None),
        "atan2" => binary_cpu("e1", "e2", f64::atan2, None),
        "clamp" => nary_cpu(&["e", "low", "high"], |n| js_min(n[2], js_max(n[1], n[0]))),
        "mix" => nary_cpu(&["e1", "e2", "e3"], |n| n[0] * (1.0 - n[2]) + n[1] * n[2]),
        "smoothstep" => nary_cpu(&["low", "high", "x"], |n| {
            let t = js_min(1.0, js_max(0.0, (n[2] - n[0]) / (n[1] - n[0])));
            t * t * (3.0 - 2.0 * t)
        }),
        "dot" => Arc::new(|ctx: &CpuCtx<'_>| {
            let products = zip(&[ctx.input("e1"), ctx.input("e2")], |n| n[0] * n[1]);
            let sum = products.iter().fold(0.0, |a, b| a + b);
            result(coerce(&[sum], ctx.output_type))
        }),
        "reflect" => Arc::new(|ctx: &CpuCtx<'_>| {
            let (incident, normal) = (ctx.input("e1"), ctx.input("e2"));
            // Each product rounds to f32 before the sum, as the TS CPU does.
            let products = zip(&[normal.clone(), incident.clone()], |n| {
                f64::from((n[0] * n[1]) as f32)
            });
            let dot = f64::from(products.iter().fold(0.0, |a, b| a + b) as f32);
            let reflected = zip(&[incident, normal], |n| n[0] - 2.0 * dot * n[1]);
            result(coerce(&reflected, ctx.output_type))
        }),
        "distance" => Arc::new(|ctx: &CpuCtx<'_>| {
            let diff = zip(&[ctx.input("e1"), ctx.input("e2")], |n| n[0] - n[1]);
            result(vec![length(&diff) as f32 as f64])
        }),
        "length" => {
            Arc::new(|ctx: &CpuCtx<'_>| result(vec![length(&ctx.input("e1")) as f32 as f64]))
        }
        "normalize" => Arc::new(|ctx: &CpuCtx<'_>| {
            let v = ctx.input("e");
            let len = length(&v);
            let scaled: Value = v.iter().map(|n| n / len).collect();
            result(coerce(&scaled, ctx.output_type))
        }),
        "cross" => Arc::new(|ctx: &CpuCtx<'_>| {
            let (a, d) = (fit(&ctx.input("e1"), 3), fit(&ctx.input("e2"), 3));
            let v = [
                a[1] * d[2] - a[2] * d[1],
                a[2] * d[0] - a[0] * d[2],
                a[0] * d[1] - a[1] * d[0],
            ];
            result(coerce(&v, WgslType::Vec3f))
        }),
        "separate-vector" => Arc::new(|ctx: &CpuCtx<'_>| {
            let v = ctx.input("v");
            ["x", "y", "z", "w"]
                .iter()
                .enumerate()
                .map(|(i, c)| ((*c).to_owned(), vec![v.get(i).copied().unwrap_or(0.0)]))
                .collect()
        }),
        "component-count" => Arc::new(|ctx: &CpuCtx<'_>| {
            output("count", vec![ctx.input_type("value").components() as f64])
        }),
        "compare" => Arc::new(|ctx: &CpuCtx<'_>| {
            let op: fn(f64, f64) -> bool = match setting(ctx, "op", "<") {
                "<=" => |a, b| a <= b,
                "==" => |a, b| a == b,
                "!=" => |a, b| a != b,
                ">=" => |a, b| a >= b,
                ">" => |a, b| a > b,
                _ => |a, b| a < b,
            };
            let v = zip(&[ctx.input("a"), ctx.input("b")], |n| {
                f64::from(u8::from(op(n[0], n[1])))
            });
            result(coerce(&v, ctx.output_type))
        }),
        "switch" => Arc::new(|ctx: &CpuCtx<'_>| {
            let values = [
                ctx.input("condition"),
                ctx.input("false"),
                ctx.input("true"),
            ];
            let v = zip(&values, |n| if n[0] != 0.0 { n[2] } else { n[1] });
            result(coerce(&v, ctx.output_type))
        }),
        "boolean-math" => Arc::new(|ctx: &CpuCtx<'_>| {
            let op: fn(bool, bool) -> bool = match setting(ctx, "op", "and") {
                "or" => |a, b| a | b,
                "xor" => |a, b| a != b,
                "nand" => |a, b| !(a & b),
                "nor" => |a, b| !(a | b),
                "xnor" => |a, b| a == b,
                _ => |a, b| a & b,
            };
            let v = zip(&[ctx.input("a"), ctx.input("b")], |n| {
                f64::from(u8::from(op(n[0] != 0.0, n[1] != 0.0)))
            });
            result(coerce(&v, ctx.output_type))
        }),
        "not" => unary_cpu(|n| f64::from(u8::from(n == 0.0))),
        "reduce-boolean" => Arc::new(|ctx: &CpuCtx<'_>| {
            let values = ctx.input("e");
            let any = setting(ctx, "op", "any") == "any";
            let reduced = if any {
                values.iter().any(|n| *n != 0.0)
            } else {
                values.iter().all(|n| *n != 0.0)
            };
            result(vec![f64::from(u8::from(reduced))])
        }),
        FALLBACK => Arc::new(|ctx: &CpuCtx<'_>| {
            let chosen = if ctx.is_present(FALLBACK_VALUE) {
                FALLBACK_VALUE
            } else {
                FALLBACK_DEFAULT
            };
            result(coerce(&ctx.input(chosen), ctx.output_type))
        }),
        "bitwise" => Arc::new(|ctx: &CpuCtx<'_>| {
            let ty = ctx.output_type;
            let op: fn(i64, i64) -> i64 = match setting(ctx, "op", "&") {
                "|" => |a, b| a | b,
                "^" => |a, b| a ^ b,
                _ => |a, b| a & b,
            };
            let v = zip(&[ctx.input("a"), ctx.input("b")], |n| {
                wrap_int(ty.kind(), op(n[0] as i64, n[1] as i64))
            });
            result(coerce(&v, ty))
        }),
        "bitwise-not" => unary_int_cpu(|n| f64::from(!(n as i32)), Some(|n| !n)),
        "bit-shift" => Arc::new(|ctx: &CpuCtx<'_>| {
            let right = setting(ctx, "op", "<<") == ">>";
            let ty = ctx.output_type;
            let v = zip(&[ctx.input("a"), ctx.input("b")], |n| {
                let (a, by) = (n[0] as i64, (n[1] as i64 & 31) as u32);
                match (right, ty.kind()) {
                    (true, ScalarKind::U32) => f64::from((a as u32) >> by),
                    (true, _) => f64::from((a as i32) >> by),
                    _ => wrap_int(ty.kind(), a << by),
                }
            });
            result(coerce(&v, ty))
        }),
        "declare" => Arc::new(|ctx: &CpuCtx<'_>| {
            output(
                "value",
                ctx.resolved_inputs
                    .iter()
                    .map(|i| ctx.input(&i.id).first().copied().unwrap_or(0.0))
                    .collect(),
            )
        }),
        REROUTE => Arc::new(|ctx: &CpuCtx<'_>| output("out", ctx.input("in"))),
        _ => return None,
    };
    Some(f)
}

/// The length of a vector.
fn length(v: &[f64]) -> f64 {
    v.iter().map(|n| n * n).sum::<f64>().sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestGraph;

    fn declared(g: &mut TestGraph, ty: WgslType, x: f64) -> String {
        let d = g.add("declare");
        g.force_type(&d, ty).set(&d, "x", x);
        d
    }

    fn linked_convert(from: WgslType, x: f64, to: &str) -> f64 {
        let mut g = TestGraph::new();
        let d = declared(&mut g, from, x);
        let c = g.add(to);
        g.link((&d, "value"), (&c, "e"));
        g.eval(&c, "result")[0]
    }

    #[test]
    fn to_uint_of_a_negative_i32_link_wraps_to_the_top_u32() {
        assert_eq!(
            linked_convert(WgslType::I32, -1.0, "to-uint"),
            4_294_967_295.0
        );
    }

    #[test]
    fn to_int_of_a_u32_link_reinterprets_its_bits() {
        assert_eq!(
            linked_convert(WgslType::U32, 4_294_967_295.0, "to-int"),
            -1.0
        );
        assert_eq!(
            linked_convert(WgslType::U32, 2_147_483_648.0, "to-int"),
            -2_147_483_648.0
        );
    }

    #[test]
    fn to_int_of_a_float_link_saturates_and_nan_is_zero() {
        assert_eq!(
            linked_convert(WgslType::F32, 3e9, "to-int"),
            2_147_483_647.0
        );
        assert_eq!(linked_convert(WgslType::F32, f64::NAN, "to-int"), 0.0);
    }

    #[test]
    fn convert_takes_negative_zero_to_positive_zero() {
        let out = convert(&[-0.0], WgslType::F32, WgslType::I32);
        assert!(out[0] == 0.0 && out[0].is_sign_positive());
        let out = convert(&[-0.5], WgslType::F32, WgslType::U32);
        assert!(out[0] == 0.0 && out[0].is_sign_positive());
    }

    #[test]
    fn stored_integers_wrap_rather_than_saturate() {
        assert_eq!(as_kind(ScalarKind::I32, 4_294_967_295.0), -1.0);
        assert_eq!(as_kind(ScalarKind::U32, -1.0), 4_294_967_295.0);
    }

    fn integer_binary(ty: &str, a: f64, b: f64) -> f64 {
        let mut g = TestGraph::new();
        let node = g.add(ty);
        g.force_type(&node, WgslType::I32);
        g.set(&node, "a", a).set(&node, "b", b);
        g.eval(&node, "result")[0]
    }

    #[test]
    fn i32_min_divided_by_minus_one_wraps_to_min() {
        assert_eq!(
            integer_binary("div", f64::from(i32::MIN), -1.0),
            f64::from(i32::MIN)
        );
        assert_eq!(integer_binary("mod", f64::from(i32::MIN), -1.0), 0.0);
    }

    #[test]
    fn integer_division_and_remainder_by_zero_give_zero() {
        assert_eq!(integer_binary("div", 7.0, 0.0), 0.0);
        assert_eq!(integer_binary("mod", 7.0, 0.0), 0.0);
        assert_eq!(integer_binary("div", -7.0, 2.0), -3.0);
        assert_eq!(integer_binary("mod", -7.0, 2.0), -1.0);
    }

    #[test]
    fn sign_of_a_zero_is_positive_zero() {
        let mut g = TestGraph::new();
        let d = declared(&mut g, WgslType::F32, -0.0);
        let s = g.add("sign");
        g.link((&d, "value"), (&s, "e"));
        let [value] = g.eval(&s, "result")[..] else {
            panic!("one component")
        };
        assert!(value == 0.0 && value.is_sign_positive());
    }

    #[test]
    fn min_and_max_follow_js_for_nan_and_signed_zero() {
        let mut g = TestGraph::new();
        let (a, b, m) = (
            declared(&mut g, WgslType::F32, f64::NAN),
            declared(&mut g, WgslType::F32, 1.0),
            g.add("min"),
        );
        g.link((&a, "value"), (&m, "operands"))
            .link((&b, "value"), (&m, "operands"));
        assert!(g.eval(&m, "result")[0].is_nan());

        let mut g = TestGraph::new();
        let (a, b, m) = (
            declared(&mut g, WgslType::F32, 0.0),
            declared(&mut g, WgslType::F32, -0.0),
            g.add("min"),
        );
        g.link((&a, "value"), (&m, "operands"))
            .link((&b, "value"), (&m, "operands"));
        let [value] = g.eval(&m, "result")[..] else {
            panic!("one component")
        };
        assert!(value == 0.0 && value.is_sign_negative());
    }

    #[test]
    fn clamp_of_nan_is_nan() {
        let mut g = TestGraph::new();
        let c = g.add("clamp");
        g.set(&c, "e", f64::NAN);
        assert!(g.eval(&c, "result")[0].is_nan());
    }

    #[test]
    fn pow_of_one_to_nan_is_nan() {
        let mut g = TestGraph::new();
        let p = g.add("pow");
        g.set(&p, "e1", 1.0).set(&p, "e2", f64::NAN);
        assert!(g.eval(&p, "result")[0].is_nan());
    }

    #[test]
    fn reflect_bounces_a_vector_about_a_normal() {
        let mut g = TestGraph::new();
        let i = g.add("declare");
        g.force_type(&i, WgslType::Vec2f)
            .set(&i, "x", 1.0)
            .set(&i, "y", -1.0);
        let n = g.add("declare");
        g.force_type(&n, WgslType::Vec2f)
            .set(&n, "x", 0.0)
            .set(&n, "y", 1.0);
        let r = g.add("reflect");
        g.link((&i, "value"), (&r, "e1"))
            .link((&n, "value"), (&r, "e2"));
        assert_eq!(g.eval(&r, "result"), [1.0, 1.0]);
    }
}
