//! Helpers for the CPU implementations of nodes. Each node computes in f64
//! and rounds its result to the WGSL type of the output: f32 rounds, float to
//! integer conversions saturate (NaN gives 0), and integer arithmetic wraps.
//! Rounding once per node, from f64, is at least as accurate as the GPU's f32
//! steps, so results agree with it to within f32 precision, not bit for bit.
//!
//! Most nodes are a [`Kernel`]: arithmetic on values of up to four components
//! that a compiled evaluation runs without allocating. Their `cpu` functions
//! are built from the same kernels, so both agree to the bit.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{COMPONENT_COUNT_INPUT, FALLBACK, FALLBACK_DEFAULT, FALLBACK_VALUE};
use crate::graph::REROUTE;
use crate::types::{
    CpuCtx, CpuFn, InputValue, NodeData, NodeInputDef, ScalarKind, Value, WgslType,
};

/// Components of the widest value.
pub const LANES: usize = 4;

/// A value of up to four components, held without allocating.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Lanes {
    pub v: [f64; LANES],
    pub n: usize,
}

impl Lanes {
    /// A value's components; those past the fourth are dropped.
    pub fn of(value: &[f64]) -> Self {
        let mut lanes = Self {
            v: [0.0; LANES],
            n: value.len().min(LANES),
        };
        lanes.v[..lanes.n].copy_from_slice(&value[..lanes.n]);
        lanes
    }

    pub fn scalar(x: f64) -> Self {
        Self {
            v: [x, 0.0, 0.0, 0.0],
            n: 1,
        }
    }

    pub fn as_slice(&self) -> &[f64] {
        &self.v[..self.n]
    }

    pub fn to_vec(self) -> Value {
        self.as_slice().to_vec()
    }

    /// Component `i` as values are widened: a single component stands for
    /// all of them, and missing ones are zero.
    #[inline]
    pub fn lane(&self, i: usize) -> f64 {
        if self.n == 1 {
            self.v[0]
        } else if i < self.n {
            self.v[i]
        } else {
            0.0
        }
    }

    /// [`fit`].
    pub fn fit(&self, width: usize) -> Self {
        let mut out = Self {
            v: [0.0; LANES],
            n: width.min(LANES),
        };
        for i in 0..out.n {
            out.v[i] = self.lane(i);
        }
        out
    }

    /// [`coerce`].
    #[inline]
    pub fn coerce(&self, ty: WgslType) -> Self {
        let kind = ty.kind();
        let mut out = Self {
            v: [0.0; LANES],
            n: ty.components().min(LANES),
        };
        for i in 0..out.n {
            out.v[i] = as_kind(kind, self.lane(i));
        }
        out
    }

    /// [`convert`].
    #[inline]
    pub fn convert(&self, from: WgslType, to: WgslType) -> Self {
        let (source, kind) = (from.kind(), to.kind());
        let mut out = Self {
            v: [0.0; LANES],
            n: to.components().min(LANES),
        };
        for i in 0..out.n {
            out.v[i] = convert_scalar(kind, source, self.lane(i));
        }
        out
    }

    fn map(&self, f: impl Fn(f64) -> f64) -> Self {
        let mut out = *self;
        for c in &mut out.v[..out.n] {
            *c = f(*c);
        }
        out
    }
}

fn lane_of(value: &[f64], i: usize) -> f64 {
    if value.len() == 1 {
        value[0]
    } else {
        value.get(i).copied().unwrap_or(0.0)
    }
}

/// Component-wise `f`, a single component standing for all of them.
pub fn zip(values: &[Value], f: impl Fn(&[f64]) -> f64) -> Value {
    let width = values.iter().map(Vec::len).max().unwrap_or(0);
    let count = values.len().min(LANES);
    (0..width)
        .map(|i| {
            let mut args = [0.0; LANES];
            for (slot, v) in args.iter_mut().zip(values) {
                *slot = lane_of(v, i);
            }
            f(&args[..count])
        })
        .collect()
}

/// [`zip`] of values held as lanes.
#[inline]
pub fn zip_lanes(values: &[Lanes], f: impl Fn(&[f64]) -> f64) -> Lanes {
    let width = values.iter().map(|v| v.n).max().unwrap_or(0);
    let count = values.len().min(LANES);
    let mut out = Lanes {
        v: [0.0; LANES],
        n: width,
    };
    for (i, lane) in out.v.iter_mut().enumerate().take(width) {
        let mut args = [0.0; LANES];
        for (slot, v) in args.iter_mut().zip(values) {
            *slot = v.lane(i);
        }
        *lane = f(&args[..count]);
    }
    out
}

/// A value with `width` components, a single one standing for all of them.
pub fn fit(value: &[f64], width: usize) -> Value {
    (0..width).map(|i| lane_of(value, i)).collect()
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
#[inline]
pub fn as_kind(kind: ScalarKind, n: f64) -> f64 {
    match kind {
        ScalarKind::I32 => f64::from(low_bits(n) as i32),
        ScalarKind::U32 => f64::from(low_bits(n)),
        ScalarKind::Bool => f64::from(u8::from(n != 0.0)),
        ScalarKind::F32 => f64::from(n as f32),
    }
}

/// A number of kind `source` as `kind`, as [`convert`] takes each component.
#[inline]
fn convert_scalar(kind: ScalarKind, source: ScalarKind, n: f64) -> f64 {
    match (kind, source) {
        (ScalarKind::I32, ScalarKind::F32) => f64::from(n as i32),
        (ScalarKind::U32, ScalarKind::F32) => f64::from(n as u32),
        _ => as_kind(kind, n),
    }
}

/// A value of type `from` as `to`, the way WGSL's conversion constructors
/// take it: an f32 saturates to an integer, and an integer reinterprets the
/// other integer's bits. Converting by the source type is what makes
/// `to-uint(-1)` the top u32.
pub fn convert(value: &[f64], from: WgslType, to: WgslType) -> Value {
    let (source, kind) = (from.kind(), to.kind());
    (0..to.components())
        .map(|i| convert_scalar(kind, source, lane_of(value, i)))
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
    (0..ty.components())
        .map(|i| as_kind(kind, lane_of(value, i)))
        .collect()
}

/// WGSL's `round`: halves go to the even neighbour.
pub fn round_half_even(n: f64) -> f64 {
    n.round_ties_even()
}

/// WGSL's `sign`: +0 for either zero (WGSL does not keep the sign of zero).
pub fn sign(n: f64) -> f64 {
    if n == 0.0 { 0.0 } else { n.signum() }
}

/// Minimum: a NaN operand gives NaN, and -0 is below +0. WGSL leaves NaN
/// undefined, so the CPU pins it here.
pub fn nan_min(a: f64, b: f64) -> f64 {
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

/// Maximum, with the same NaN and zero rules as [`nan_min`].
pub fn nan_max(a: f64, b: f64) -> f64 {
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

/// Power with NaN exponents giving NaN, and ±1 to an infinite power giving
/// NaN, where C and Rust's `powf` give 1. WGSL leaves both undefined.
pub fn pow_pinned(a: f64, b: f64) -> f64 {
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

pub type IntOp1 = fn(i64) -> i64;
pub type IntOp2 = fn(i64, i64) -> i64;

/// The arithmetic of a node, on its inputs converted to their types.
/// Integer outputs use `int` where given, on wrapping 32-bit values.
#[derive(Clone, Copy)]
pub enum Kernel {
    /// `f` of each component of `e`.
    Unary {
        f: fn(f64) -> f64,
        int: Option<IntOp1>,
    },
    /// Its operands folded by `f`.
    Variadic {
        f: fn(f64, f64) -> f64,
        int: Option<IntOp2>,
    },
    /// `f` of the components of two inputs.
    Binary {
        a: &'static str,
        b: &'static str,
        f: fn(f64, f64) -> f64,
        int: Option<IntOp2>,
    },
    /// `f` of the components of its inputs, in order.
    Nary {
        ids: &'static [&'static str],
        f: fn(&[f64]) -> f64,
    },
    Dot,
    Reflect,
    Distance,
    Length,
    Normalize,
    Cross,
    Separate,
    ComponentCount,
    Compare(fn(f64, f64) -> bool),
    Switch,
    BooleanMath(fn(bool, bool) -> bool),
    Reduce {
        any: bool,
    },
    Bitwise(IntOp2),
    BitShift {
        right: bool,
    },
    /// One component from each of its resolved inputs.
    Declare,
    Reroute,
    /// To the output's scalar kind, rounding floats by `round` first if given.
    Convert {
        round: Option<fn(f64) -> f64>,
    },
}

/// A node's kernel, picked by its data (an operator setting, say).
pub type KernelOf = Arc<dyn Fn(&NodeData) -> Kernel + Send + Sync>;

const RESULT: &[&str] = &["result"];

impl Kernel {
    /// The inputs `apply` takes, in order. A variadic kernel takes every
    /// operand of its one input.
    pub fn inputs(&self, resolved: &[NodeInputDef]) -> Vec<String> {
        let ids: &[&str] = match self {
            Self::Unary { .. } | Self::Normalize | Self::Reduce { .. } | Self::Convert { .. } => {
                &["e"]
            }
            Self::Variadic { .. } => &["operands"],
            Self::Binary { a, b, .. } => return vec![(*a).to_owned(), (*b).to_owned()],
            Self::Nary { ids, .. } => ids,
            Self::Dot | Self::Reflect | Self::Distance | Self::Cross => &["e1", "e2"],
            Self::Length => &["e1"],
            Self::Separate => &["v"],
            Self::ComponentCount => &[],
            Self::Compare(_) | Self::BooleanMath(_) | Self::Bitwise(_) | Self::BitShift { .. } => {
                &["a", "b"]
            }
            Self::Switch => &["condition", "false", "true"],
            Self::Declare => return resolved.iter().map(|i| i.id.clone()).collect(),
            Self::Reroute => &["in"],
        };
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    pub fn is_variadic(&self) -> bool {
        matches!(self, Self::Variadic { .. })
    }

    /// The input whose type `apply` is given as `input`, if it reads one.
    pub fn type_input(&self) -> Option<&'static str> {
        match self {
            Self::ComponentCount => Some(COMPONENT_COUNT_INPUT),
            Self::Convert { .. } => Some("e"),
            _ => None,
        }
    }

    /// The outputs `apply` gives, in order.
    pub fn outputs(&self) -> &'static [&'static str] {
        match self {
            Self::Separate => &["x", "y", "z", "w"],
            Self::ComponentCount => &["count"],
            Self::Declare => &["value"],
            Self::Reroute => &["out"],
            _ => RESULT,
        }
    }

    /// Computes the outputs into `out`, in `outputs()` order, from the
    /// values `regs[ins[i]]`, in `inputs()` order, each converted to its
    /// input's type. `output` is the node's output type, `input` the type of
    /// its `type_input`.
    #[inline]
    pub fn apply(
        &self,
        regs: &[Lanes],
        ins: &[u32],
        output: WgslType,
        input: WgslType,
        out: &mut [Lanes; LANES],
    ) {
        let at = |i: usize| {
            ins.get(i)
                .map_or_else(Lanes::default, |&r| regs[r as usize])
        };
        let ty = output;
        out[0] = match *self {
            Self::Unary { f, int } => {
                let e = at(0);
                match int.filter(|_| is_integer(ty)) {
                    Some(g) => e.map(|n| wrap_int(ty.kind(), g(n as i64))),
                    None => e.map(f),
                }
                .coerce(ty)
            }
            Self::Variadic { f, int } => {
                let first = if ins.is_empty() {
                    Lanes::scalar(0.0)
                } else {
                    at(0)
                };
                let mut folded = first.coerce(ty);
                let rest = ins.iter().skip(1).map(|&b| regs[b as usize]);
                match int.filter(|_| is_integer(ty)) {
                    Some(g) => {
                        let kind = ty.kind();
                        for b in rest {
                            folded = zip_lanes(&[folded, b], |n| {
                                wrap_int(kind, g(n[0] as i64, n[1] as i64))
                            })
                            .coerce(ty);
                        }
                    }
                    None => {
                        for b in rest {
                            folded = zip_lanes(&[folded, b], |n| f(n[0], n[1])).coerce(ty);
                        }
                    }
                }
                folded
            }
            Self::Binary { f, int, .. } => match int.filter(|_| is_integer(ty)) {
                Some(g) => {
                    let kind = ty.kind();
                    zip_lanes(&[at(0), at(1)], |n| {
                        wrap_int(kind, g(n[0] as i64, n[1] as i64))
                    })
                    .coerce(ty)
                }
                None => zip_lanes(&[at(0), at(1)], |n| f(n[0], n[1])).coerce(ty),
            },
            Self::Nary { f, .. } => {
                let count = ins.len().min(LANES);
                let values = [at(0), at(1), at(2), at(3)];
                zip_lanes(&values[..count], f).coerce(ty)
            }
            Self::Dot => {
                let products = zip_lanes(&[at(0), at(1)], |n| n[0] * n[1]);
                let sum = products.as_slice().iter().fold(0.0, |a, b| a + b);
                Lanes::scalar(sum).coerce(ty)
            }
            Self::Reflect => {
                let (incident, normal) = (at(0), at(1));
                // Each product rounds to f32 before the sum, as the GPU computes it.
                let products = zip_lanes(&[normal, incident], |n| f64::from((n[0] * n[1]) as f32));
                let dot = f64::from(products.as_slice().iter().fold(0.0, |a, b| a + b) as f32);
                zip_lanes(&[incident, normal], |n| n[0] - 2.0 * dot * n[1]).coerce(ty)
            }
            Self::Distance => {
                let diff = zip_lanes(&[at(0), at(1)], |n| n[0] - n[1]);
                Lanes::scalar(length(diff.as_slice()) as f32 as f64)
            }
            Self::Length => Lanes::scalar(length(at(0).as_slice()) as f32 as f64),
            Self::Normalize => {
                let v = at(0);
                let len = length(v.as_slice());
                v.map(|n| n / len).coerce(ty)
            }
            Self::Cross => {
                let (a, d) = (at(0).fit(3), at(1).fit(3));
                Lanes {
                    v: [
                        a.v[1] * d.v[2] - a.v[2] * d.v[1],
                        a.v[2] * d.v[0] - a.v[0] * d.v[2],
                        a.v[0] * d.v[1] - a.v[1] * d.v[0],
                        0.0,
                    ],
                    n: 3,
                }
                .coerce(WgslType::Vec3f)
            }
            Self::Separate => {
                let v = at(0);
                for (i, slot) in out.iter_mut().enumerate() {
                    *slot = Lanes::scalar(if i < v.n { v.v[i] } else { 0.0 });
                }
                return;
            }
            Self::ComponentCount => Lanes::scalar(input.components() as f64),
            Self::Compare(op) => {
                zip_lanes(&[at(0), at(1)], |n| f64::from(u8::from(op(n[0], n[1])))).coerce(ty)
            }
            Self::Switch => zip_lanes(&[at(0), at(1), at(2)], |n| {
                if n[0] != 0.0 { n[2] } else { n[1] }
            })
            .coerce(ty),
            Self::BooleanMath(op) => zip_lanes(&[at(0), at(1)], |n| {
                f64::from(u8::from(op(n[0] != 0.0, n[1] != 0.0)))
            })
            .coerce(ty),
            Self::Reduce { any } => {
                let values = at(0);
                let values = values.as_slice();
                let reduced = if any {
                    values.iter().any(|n| *n != 0.0)
                } else {
                    values.iter().all(|n| *n != 0.0)
                };
                Lanes::scalar(f64::from(u8::from(reduced)))
            }
            Self::Bitwise(op) => zip_lanes(&[at(0), at(1)], |n| {
                wrap_int(ty.kind(), op(n[0] as i64, n[1] as i64))
            })
            .coerce(ty),
            Self::BitShift { right } => zip_lanes(&[at(0), at(1)], |n| {
                let (a, by) = (n[0] as i64, (n[1] as i64 & 31) as u32);
                match (right, ty.kind()) {
                    (true, ScalarKind::U32) => f64::from((a as u32) >> by),
                    (true, _) => f64::from((a as i32) >> by),
                    _ => wrap_int(ty.kind(), a << by),
                }
            })
            .coerce(ty),
            Self::Declare => {
                let mut value = Lanes {
                    v: [0.0; LANES],
                    n: ins.len().min(LANES),
                };
                for (slot, &input) in value.v.iter_mut().zip(ins) {
                    *slot = regs[input as usize]
                        .as_slice()
                        .first()
                        .copied()
                        .unwrap_or(0.0);
                }
                value
            }
            Self::Reroute => at(0),
            Self::Convert { round } => {
                let e = at(0);
                match round {
                    Some(r) => e.map(r),
                    None => e,
                }
                .convert(input, ty)
            }
        };
    }
}

/// The `cpu` of a node computed by a kernel.
pub fn kernel_cpu(of: KernelOf) -> CpuFn {
    Arc::new(move |ctx: &CpuCtx<'_>| {
        let kernel = of(ctx.data);
        let mut ins: Vec<Lanes> = Vec::new();
        for id in kernel.inputs(ctx.resolved_inputs) {
            if kernel.is_variadic() {
                ins.extend(ctx.operands(&id).iter().map(|v| Lanes::of(v)));
            } else {
                ins.push(Lanes::of(&ctx.input(&id)));
            }
        }
        let input = kernel
            .type_input()
            .map_or(WgslType::F32, |id| ctx.input_type(id));
        let mut out = [Lanes::default(); LANES];
        let indices: Vec<u32> = (0..ins.len() as u32).collect();
        kernel.apply(&ins, &indices, ctx.output_type, input, &mut out);
        kernel
            .outputs()
            .iter()
            .zip(out)
            .map(|(id, value)| ((*id).to_owned(), value.to_vec()))
            .collect()
    })
}

fn setting<'a>(data: &'a NodeData, key: &str, default: &'a str) -> &'a str {
    data.settings.get(key).map_or(default, String::as_str)
}

fn unary(f: fn(f64) -> f64) -> Kernel {
    Kernel::Unary { f, int: None }
}

fn binary(a: &'static str, b: &'static str, f: fn(f64, f64) -> f64, int: Option<IntOp2>) -> Kernel {
    Kernel::Binary { a, b, f, int }
}

/// The kernel of a node type with fixed sockets.
pub(super) fn standard_kernel(type_id: &str) -> Option<KernelOf> {
    let kernel = match type_id {
        "sin" => unary(f64::sin),
        "cos" => unary(f64::cos),
        "tan" => unary(f64::tan),
        "atan" => unary(f64::atan),
        "floor" => unary(f64::floor),
        "ceil" => unary(f64::ceil),
        "fract" => unary(|n| n - n.floor()),
        "round" => unary(round_half_even),
        "sqrt" => unary(f64::sqrt),
        "log" => unary(f64::ln),
        "exp" => unary(f64::exp),
        "abs" => Kernel::Unary {
            f: f64::abs,
            int: Some(i64::abs),
        },
        "sign" => unary(sign),
        "negate" => Kernel::Unary {
            f: |n| -n,
            int: Some(i64::wrapping_neg),
        },
        "add" => Kernel::Variadic {
            f: |a, b| a + b,
            int: Some(i64::wrapping_add),
        },
        "mul" => Kernel::Variadic {
            f: |a, b| a * b,
            int: Some(i64::wrapping_mul),
        },
        "min" => Kernel::Variadic {
            f: nan_min,
            int: None,
        },
        "max" => Kernel::Variadic {
            f: nan_max,
            int: None,
        },
        "sub" => binary("a", "b", |a, b| a - b, Some(i64::wrapping_sub)),
        // Division by zero gives 0, as the shader's safeDiv helpers do. Integer
        // division truncates, and i32 MIN / -1 wraps back to MIN.
        "div" => binary(
            "a",
            "b",
            |a, b| if b == 0.0 { 0.0 } else { a / b },
            Some(|a: i64, b: i64| if b == 0 { 0 } else { a.wrapping_div(b) }),
        ),
        "mod" => binary(
            "a",
            "b",
            |a, b| if b == 0.0 { 0.0 } else { a % b },
            Some(|a: i64, b: i64| if b == 0 { 0 } else { a.wrapping_rem(b) }),
        ),
        "pow" => binary("e1", "e2", pow_pinned, None),
        "step" => binary("e1", "e2", |edge, x| f64::from(u8::from(x >= edge)), None),
        "atan2" => binary("e1", "e2", f64::atan2, None),
        "clamp" => Kernel::Nary {
            ids: &["e", "low", "high"],
            f: |n| nan_min(n[2], nan_max(n[1], n[0])),
        },
        "mix" => Kernel::Nary {
            ids: &["e1", "e2", "e3"],
            f: |n| n[0] * (1.0 - n[2]) + n[1] * n[2],
        },
        "smoothstep" => Kernel::Nary {
            ids: &["low", "high", "x"],
            f: |n| {
                let t = nan_min(1.0, nan_max(0.0, (n[2] - n[0]) / (n[1] - n[0])));
                t * t * (3.0 - 2.0 * t)
            },
        },
        "dot" => Kernel::Dot,
        "reflect" => Kernel::Reflect,
        "distance" => Kernel::Distance,
        "length" => Kernel::Length,
        "normalize" => Kernel::Normalize,
        "cross" => Kernel::Cross,
        "separate-vector" => Kernel::Separate,
        "component-count" => Kernel::ComponentCount,
        "compare" => {
            return Some(Arc::new(|data: &NodeData| {
                Kernel::Compare(match setting(data, "op", "<") {
                    "<=" => |a, b| a <= b,
                    "==" => |a, b| a == b,
                    "!=" => |a, b| a != b,
                    ">=" => |a, b| a >= b,
                    ">" => |a, b| a > b,
                    _ => |a, b| a < b,
                })
            }));
        }
        "switch" => Kernel::Switch,
        "boolean-math" => {
            return Some(Arc::new(|data: &NodeData| {
                Kernel::BooleanMath(match setting(data, "op", "and") {
                    "or" => |a, b| a | b,
                    "xor" => |a, b| a != b,
                    "nand" => |a, b| !(a & b),
                    "nor" => |a, b| !(a | b),
                    "xnor" => |a, b| a == b,
                    _ => |a, b| a & b,
                })
            }));
        }
        "not" => unary(|n| f64::from(u8::from(n == 0.0))),
        "reduce-boolean" => {
            return Some(Arc::new(|data: &NodeData| Kernel::Reduce {
                any: setting(data, "op", "any") == "any",
            }));
        }
        "bitwise" => {
            return Some(Arc::new(|data: &NodeData| {
                Kernel::Bitwise(match setting(data, "op", "&") {
                    "|" => |a, b| a | b,
                    "^" => |a, b| a ^ b,
                    _ => |a, b| a & b,
                })
            }));
        }
        "bitwise-not" => Kernel::Unary {
            f: |n| f64::from(!(n as i32)),
            int: Some(|n| !n),
        },
        "bit-shift" => {
            return Some(Arc::new(|data: &NodeData| Kernel::BitShift {
                right: setting(data, "op", "<<") == ">>",
            }));
        }
        "declare" => Kernel::Declare,
        REROUTE => Kernel::Reroute,
        _ => return None,
    };
    Some(Arc::new(move |_: &NodeData| kernel))
}

/// The CPU implementation of a node type with fixed sockets that isn't a kernel.
pub(super) fn standard_cpu(type_id: &str) -> Option<CpuFn> {
    let f: CpuFn = match type_id {
        FALLBACK => Arc::new(|ctx: &CpuCtx<'_>| {
            let chosen = if ctx.is_present(FALLBACK_VALUE) {
                FALLBACK_VALUE
            } else {
                FALLBACK_DEFAULT
            };
            result(coerce(&ctx.input(chosen), ctx.output_type))
        }),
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
    fn min_and_max_pin_nan_and_signed_zero() {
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
