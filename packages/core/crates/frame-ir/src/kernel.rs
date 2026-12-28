//! The arithmetic of a node, as data: a kernel applies to registers of up to
//! four components. Each node computes in f64 and rounds its result to its
//! output type: f32 rounds, float to integer conversions saturate (NaN gives 0),
//! and integer arithmetic wraps.

use crate::value::{
    LANES, Lanes, Scalar, Ty, is_integer, length, nan_max, nan_min, pow_pinned, sign, wrap_int,
};

/// A node's kernel. `apply` computes its outputs from its inputs.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Kernel {
    Unary(UnaryOp),
    Variadic(VariadicOp),
    Binary {
        op: BinaryOp,
        inputs: BinaryInputs,
    },
    Nary(NaryOp),
    Dot,
    Reflect,
    Distance,
    Length,
    Normalize,
    Cross,
    Separate,
    ComponentCount,
    Compare(CompareOp),
    Switch,
    BooleanMath(BoolOp),
    Reduce {
        any: bool,
    },
    Bitwise(BitOp),
    BitShift {
        right: bool,
    },
    /// One component from each of its resolved inputs.
    Declare,
    /// The texel a UV position (`uv`, origin bottom left, y up) falls on in an image of `size`
    /// texels: rows go down, so the row is counted from the top.
    UvToTexel,
    /// A stick (`stick`, a vector of -1 to 1) with a dead zone (`zone`, a radius): zero inside
    /// it, and rescaled from its edge to 1 outside, so a stick starts smoothly.
    DeadZone,
    Reroute,
    /// To the output's scalar kind, rounding floats by `round` first if given.
    Convert {
        round: Option<RoundOp>,
    },
}

/// The names of a binary kernel's two inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BinaryInputs {
    /// `a` and `b`.
    Ab,
    /// `e1` and `e2`.
    E1E2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum UnaryOp {
    Sin,
    Cos,
    Tan,
    Atan,
    Floor,
    Ceil,
    Fract,
    Round,
    Sqrt,
    Ln,
    Exp,
    Abs,
    Sign,
    Negate,
    Not,
    BitwiseNot,
}

impl UnaryOp {
    pub(crate) fn float(self, n: f64) -> f64 {
        match self {
            Self::Sin => n.sin(),
            Self::Cos => n.cos(),
            Self::Tan => n.tan(),
            Self::Atan => n.atan(),
            Self::Floor => n.floor(),
            Self::Ceil => n.ceil(),
            Self::Fract => n - n.floor(),
            Self::Round => n.round_ties_even(),
            Self::Sqrt => n.sqrt(),
            Self::Ln => n.ln(),
            Self::Exp => n.exp(),
            Self::Abs => n.abs(),
            Self::Sign => sign(n),
            Self::Negate => -n,
            Self::Not => f64::from(u8::from(n == 0.0)),
            Self::BitwiseNot => f64::from(!(n as i32)),
        }
    }

    /// The integer form, for integer outputs.
    fn int(self) -> Option<fn(i64) -> i64> {
        match self {
            Self::Abs => Some(i64::abs),
            Self::Negate => Some(i64::wrapping_neg),
            Self::BitwiseNot => Some(|n| !n),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum VariadicOp {
    Add,
    Mul,
    Min,
    Max,
}

impl VariadicOp {
    pub(crate) fn float(self, a: f64, b: f64) -> f64 {
        match self {
            Self::Add => a + b,
            Self::Mul => a * b,
            Self::Min => nan_min(a, b),
            Self::Max => nan_max(a, b),
        }
    }

    fn int(self) -> Option<fn(i64, i64) -> i64> {
        match self {
            Self::Add => Some(i64::wrapping_add),
            Self::Mul => Some(i64::wrapping_mul),
            Self::Min | Self::Max => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BinaryOp {
    Sub,
    /// Division by zero gives 0, as the shader's safeDiv helpers do.
    Div,
    /// Remainder by zero gives 0.
    Mod,
    Pow,
    /// 0 below the edge, 1 at or above it.
    Step,
    Atan2,
}

impl BinaryOp {
    pub(crate) fn float(self, a: f64, b: f64) -> f64 {
        match self {
            Self::Sub => a - b,
            Self::Div => {
                if b == 0.0 {
                    0.0
                } else {
                    a / b
                }
            }
            Self::Mod => {
                if b == 0.0 {
                    0.0
                } else {
                    a % b
                }
            }
            Self::Pow => pow_pinned(a, b),
            Self::Step => f64::from(u8::from(b >= a)),
            Self::Atan2 => a.atan2(b),
        }
    }

    /// Integer division truncates, and i32 MIN / -1 wraps back to MIN.
    fn int(self) -> Option<fn(i64, i64) -> i64> {
        match self {
            Self::Sub => Some(i64::wrapping_sub),
            Self::Div => Some(|a, b| if b == 0 { 0 } else { a.wrapping_div(b) }),
            Self::Mod => Some(|a, b| if b == 0 { 0 } else { a.wrapping_rem(b) }),
            Self::Pow | Self::Step | Self::Atan2 => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum NaryOp {
    /// `clamp(e, low, high)`.
    Clamp,
    /// `mix(e1, e2, e3)`.
    Mix,
    /// `smoothstep(low, high, x)`.
    Smoothstep,
}

impl NaryOp {
    fn float(self, n: &[f64]) -> f64 {
        match self {
            Self::Clamp => nan_min(n[2], nan_max(n[1], n[0])),
            Self::Mix => n[0] * (1.0 - n[2]) + n[1] * n[2],
            Self::Smoothstep => {
                let t = nan_min(1.0, nan_max(0.0, (n[2] - n[0]) / (n[1] - n[0])));
                t * t * (3.0 - 2.0 * t)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CompareOp {
    Lt,
    Le,
    Eq,
    Ne,
    Ge,
    Gt,
}

impl CompareOp {
    fn eval(self, a: f64, b: f64) -> bool {
        match self {
            Self::Lt => a < b,
            Self::Le => a <= b,
            Self::Eq => a == b,
            Self::Ne => a != b,
            Self::Ge => a >= b,
            Self::Gt => a > b,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BoolOp {
    And,
    Or,
    Xor,
    Nand,
    Nor,
    Xnor,
}

impl BoolOp {
    fn eval(self, a: bool, b: bool) -> bool {
        match self {
            Self::And => a & b,
            Self::Or => a | b,
            Self::Xor => a != b,
            Self::Nand => !(a & b),
            Self::Nor => !(a | b),
            Self::Xnor => a == b,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BitOp {
    And,
    Or,
    Xor,
}

impl BitOp {
    fn eval(self, a: i64, b: i64) -> i64 {
        match self {
            Self::And => a & b,
            Self::Or => a | b,
            Self::Xor => a ^ b,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum RoundOp {
    Floor,
    Ceil,
    Round,
    Trunc,
}

impl RoundOp {
    fn float(self, n: f64) -> f64 {
        match self {
            Self::Floor => n.floor(),
            Self::Ceil => n.ceil(),
            Self::Round => n.round_ties_even(),
            Self::Trunc => n.trunc(),
        }
    }
}

impl Kernel {
    /// Whether the kernel takes every operand of its one input.
    pub fn is_variadic(&self) -> bool {
        matches!(self, Self::Variadic(_))
    }

    /// Computes the outputs into `out`, in the node's output order, from the
    /// values `regs[ins[i]]`, in the node's input order, each converted to its
    /// input's type. `output` is the node's output type, `input` the type of
    /// its `type_input`.
    #[inline]
    pub fn apply(
        &self,
        regs: &[Lanes],
        ins: &[u32],
        output: Ty,
        input: Ty,
        out: &mut [Lanes; LANES],
    ) {
        let at = |i: usize| {
            ins.get(i)
                .map_or_else(Lanes::default, |&r| regs[r as usize])
        };
        let ty = output;
        out[0] = match *self {
            Self::Unary(op) => {
                let e = at(0);
                match op.int().filter(|_| is_integer(ty)) {
                    Some(g) => e.map(|n| wrap_int(ty.kind, g(n as i64))),
                    None => e.map(|n| op.float(n)),
                }
                .coerce(ty)
            }
            Self::Variadic(op) => {
                let first = if ins.is_empty() {
                    Lanes::scalar(0.0)
                } else {
                    at(0)
                };
                let mut folded = first.coerce(ty);
                let rest = ins.iter().skip(1).map(|&b| regs[b as usize]);
                match op.int().filter(|_| is_integer(ty)) {
                    Some(g) => {
                        let kind = ty.kind;
                        for b in rest {
                            folded = crate::value::zip_lanes(&[folded, b], |n| {
                                wrap_int(kind, g(n[0] as i64, n[1] as i64))
                            })
                            .coerce(ty);
                        }
                    }
                    None => {
                        for b in rest {
                            folded =
                                crate::value::zip_lanes(&[folded, b], |n| op.float(n[0], n[1]))
                                    .coerce(ty);
                        }
                    }
                }
                folded
            }
            Self::Binary { op, .. } => match op.int().filter(|_| is_integer(ty)) {
                Some(g) => {
                    let kind = ty.kind;
                    crate::value::zip_lanes(&[at(0), at(1)], |n| {
                        wrap_int(kind, g(n[0] as i64, n[1] as i64))
                    })
                    .coerce(ty)
                }
                None => {
                    crate::value::zip_lanes(&[at(0), at(1)], |n| op.float(n[0], n[1])).coerce(ty)
                }
            },
            Self::Nary(op) => {
                let count = ins.len().min(LANES);
                let values = [at(0), at(1), at(2), at(3)];
                crate::value::zip_lanes(&values[..count], |n| op.float(n)).coerce(ty)
            }
            Self::Dot => {
                let products = crate::value::zip_lanes(&[at(0), at(1)], |n| n[0] * n[1]);
                let sum = products.as_slice().iter().fold(0.0, |a, b| a + b);
                Lanes::scalar(sum).coerce(ty)
            }
            Self::Reflect => {
                let (incident, normal) = (at(0), at(1));
                // Each product rounds to f32 before the sum, as the GPU computes it.
                let products = crate::value::zip_lanes(&[normal, incident], |n| {
                    f64::from((n[0] * n[1]) as f32)
                });
                let dot = f64::from(products.as_slice().iter().fold(0.0, |a, b| a + b) as f32);
                crate::value::zip_lanes(&[incident, normal], |n| n[0] - 2.0 * dot * n[1]).coerce(ty)
            }
            Self::Distance => {
                let diff = crate::value::zip_lanes(&[at(0), at(1)], |n| n[0] - n[1]);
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
                .coerce(Ty::new(Scalar::F32, 3))
            }
            Self::Separate => {
                let v = at(0);
                for (i, slot) in out.iter_mut().enumerate() {
                    *slot = Lanes::scalar(if i < v.n { v.v[i] } else { 0.0 });
                }
                return;
            }
            Self::ComponentCount => Lanes::scalar(input.components() as f64),
            Self::Compare(op) => crate::value::zip_lanes(&[at(0), at(1)], |n| {
                f64::from(u8::from(op.eval(n[0], n[1])))
            })
            .coerce(ty),
            Self::Switch => crate::value::zip_lanes(&[at(0), at(1), at(2)], |n| {
                if n[0] != 0.0 { n[2] } else { n[1] }
            })
            .coerce(ty),
            Self::BooleanMath(op) => crate::value::zip_lanes(&[at(0), at(1)], |n| {
                f64::from(u8::from(op.eval(n[0] != 0.0, n[1] != 0.0)))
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
            Self::Bitwise(op) => crate::value::zip_lanes(&[at(0), at(1)], |n| {
                wrap_int(ty.kind, op.eval(n[0] as i64, n[1] as i64))
            })
            .coerce(ty),
            Self::BitShift { right } => crate::value::zip_lanes(&[at(0), at(1)], |n| {
                let (a, by) = (n[0] as i64, (n[1] as i64 & 31) as u32);
                match (right, ty.kind) {
                    (true, Scalar::U32) => f64::from((a as u32) >> by),
                    (true, _) => f64::from((a as i32) >> by),
                    _ => wrap_int(ty.kind, a << by),
                }
            })
            .coerce(ty),
            Self::UvToTexel => {
                let (uv, size) = (at(0).fit(2), at(1).fit(2));
                Lanes {
                    v: [
                        (uv.v[0] * size.v[0]).floor(),
                        ((1.0 - uv.v[1]) * size.v[1]).floor(),
                        0.0,
                        0.0,
                    ],
                    n: 2,
                }
                .coerce(ty)
            }
            Self::DeadZone => {
                let (stick, zone) = (at(0).fit(2), at(1).v[0].clamp(0.0, 1.0));
                let (x, y) = (stick.v[0], stick.v[1]);
                let length = x.hypot(y);
                let scale = if length <= zone || zone >= 1.0 {
                    0.0
                } else {
                    (length.min(1.0) - zone) / ((1.0 - zone) * length)
                };
                Lanes {
                    v: [x * scale, y * scale, 0.0, 0.0],
                    n: 2,
                }
                .coerce(ty)
            }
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
                    Some(r) => e.map(|n| r.float(n)),
                    None => e,
                }
                .convert(input, ty)
            }
        };
    }
}
