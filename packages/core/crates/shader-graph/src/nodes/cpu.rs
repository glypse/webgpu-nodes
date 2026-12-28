//! Helpers for the CPU implementations of nodes. The arithmetic lives in
//! `frame-ir`, which the frame program's executor runs too; this module gives
//! it the editor's types and the descriptors' input names.
//!
//! Most nodes are a [`Kernel`]: arithmetic on values of up to four components
//! that a compiled evaluation runs without allocating. Their `cpu` functions
//! are built from the same kernels, so both agree to the bit.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{COMPONENT_COUNT_INPUT, FALLBACK, FALLBACK_DEFAULT, FALLBACK_VALUE};
use crate::graph::REROUTE;
use crate::types::{CpuCtx, CpuFn, InputValue, NodeData, NodeInputDef, Value, WgslType};
use frame_ir::{BinaryInputs, BinaryOp, BitOp, BoolOp, CompareOp, NaryOp, UnaryOp, VariadicOp};

pub use frame_ir::{Kernel, LANES, Lanes};

/// The kernel of a node, computed by its data: an operator setting, say.
pub type KernelOf = Arc<dyn Fn(&NodeData) -> Kernel + Send + Sync>;

/// The input and output names a kernel's `apply` reads and writes, as the
/// descriptors name them.
pub trait KernelIo {
    /// The inputs `apply` takes, in order. A variadic kernel takes every
    /// operand of its one input.
    fn inputs(&self, resolved: &[NodeInputDef]) -> Vec<String>;
    /// The input whose type `apply` is given as `input`, if it reads one.
    fn type_input(&self) -> Option<&'static str>;
    /// The outputs `apply` gives, in order.
    fn outputs(&self) -> &'static [&'static str];
}

const RESULT: &[&str] = &["result"];

impl KernelIo for Kernel {
    fn inputs(&self, resolved: &[NodeInputDef]) -> Vec<String> {
        let ids: &[&str] = match self {
            Self::Unary(_) | Self::Normalize | Self::Reduce { .. } | Self::Convert { .. } => &["e"],
            Self::Variadic(_) => &["operands"],
            Self::Binary { inputs, .. } => match inputs {
                BinaryInputs::Ab => &["a", "b"],
                BinaryInputs::E1E2 => &["e1", "e2"],
            },
            Self::Nary(NaryOp::Clamp) => &["e", "low", "high"],
            Self::Nary(NaryOp::Mix) => &["e1", "e2", "e3"],
            Self::Nary(NaryOp::Smoothstep) => &["low", "high", "x"],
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
            Self::UvToTexel => &["uv", "size"],
            Self::DeadZone => &["stick", "zone"],
        };
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    fn type_input(&self) -> Option<&'static str> {
        match self {
            Self::ComponentCount => Some(COMPONENT_COUNT_INPUT),
            Self::Convert { .. } => Some("e"),
            _ => None,
        }
    }

    fn outputs(&self) -> &'static [&'static str] {
        match self {
            Self::Separate => &["x", "y", "z", "w"],
            Self::ComponentCount => &["count"],
            Self::Declare => &["value"],
            Self::Reroute => &["out"],
            _ => RESULT,
        }
    }
}

/// A value with `width` components, a single one standing for all of them.
pub fn fit(value: &[f64], width: usize) -> Value {
    frame_ir::fit(value, width)
}

/// A value of type `from` as `to`, the way WGSL's conversion constructors
/// take it (see `frame_ir::convert`).
pub fn convert(value: &[f64], from: WgslType, to: WgslType) -> Value {
    frame_ir::convert(value, from.into(), to.into())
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
    frame_ir::coerce(value, ty.into())
}

/// Component-wise `f`, a single component standing for all of them.
pub fn zip(values: &[Value], f: impl Fn(&[f64]) -> f64) -> Value {
    frame_ir::zip(values, f)
}

/// [`zip`] of values held as lanes.
#[inline]
pub fn zip_lanes(values: &[Lanes], f: impl Fn(&[f64]) -> f64) -> Lanes {
    frame_ir::zip_lanes(values, f)
}

/// The outputs of a node with one, `result`.
pub fn result(value: Value) -> BTreeMap<String, Value> {
    BTreeMap::from([("result".to_owned(), value)])
}

pub fn output(id: &str, value: Value) -> BTreeMap<String, Value> {
    BTreeMap::from([(id.to_owned(), value)])
}

fn setting<'a>(data: &'a NodeData, key: &str, default: &'a str) -> &'a str {
    data.settings.get(key).map_or(default, String::as_str)
}

/// The kernel of a node type with fixed sockets.
pub(super) fn standard_kernel(type_id: &str) -> Option<KernelOf> {
    let unary = |op| Kernel::Unary(op);
    let binary = |op, inputs| Kernel::Binary { op, inputs };
    let kernel = match type_id {
        "sin" => unary(UnaryOp::Sin),
        "cos" => unary(UnaryOp::Cos),
        "tan" => unary(UnaryOp::Tan),
        "atan" => unary(UnaryOp::Atan),
        "floor" => unary(UnaryOp::Floor),
        "ceil" => unary(UnaryOp::Ceil),
        "fract" => unary(UnaryOp::Fract),
        "round" => unary(UnaryOp::Round),
        "sqrt" => unary(UnaryOp::Sqrt),
        "log" => unary(UnaryOp::Ln),
        "exp" => unary(UnaryOp::Exp),
        "abs" => unary(UnaryOp::Abs),
        "sign" => unary(UnaryOp::Sign),
        "negate" => unary(UnaryOp::Negate),
        "add" => Kernel::Variadic(VariadicOp::Add),
        "mul" => Kernel::Variadic(VariadicOp::Mul),
        "min" => Kernel::Variadic(VariadicOp::Min),
        "max" => Kernel::Variadic(VariadicOp::Max),
        "sub" => binary(BinaryOp::Sub, BinaryInputs::Ab),
        "div" => binary(BinaryOp::Div, BinaryInputs::Ab),
        "mod" => binary(BinaryOp::Mod, BinaryInputs::Ab),
        "pow" => binary(BinaryOp::Pow, BinaryInputs::E1E2),
        "step" => binary(BinaryOp::Step, BinaryInputs::E1E2),
        "atan2" => binary(BinaryOp::Atan2, BinaryInputs::E1E2),
        "clamp" => Kernel::Nary(NaryOp::Clamp),
        "mix" => Kernel::Nary(NaryOp::Mix),
        "smoothstep" => Kernel::Nary(NaryOp::Smoothstep),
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
                    "<=" => CompareOp::Le,
                    "==" => CompareOp::Eq,
                    "!=" => CompareOp::Ne,
                    ">=" => CompareOp::Ge,
                    ">" => CompareOp::Gt,
                    _ => CompareOp::Lt,
                })
            }));
        }
        "switch" => Kernel::Switch,
        "boolean-math" => {
            return Some(Arc::new(|data: &NodeData| {
                Kernel::BooleanMath(match setting(data, "op", "and") {
                    "or" => BoolOp::Or,
                    "xor" => BoolOp::Xor,
                    "nand" => BoolOp::Nand,
                    "nor" => BoolOp::Nor,
                    "xnor" => BoolOp::Xnor,
                    _ => BoolOp::And,
                })
            }));
        }
        "not" => unary(UnaryOp::Not),
        "reduce-boolean" => {
            return Some(Arc::new(|data: &NodeData| Kernel::Reduce {
                any: setting(data, "op", "any") == "any",
            }));
        }
        "bitwise" => {
            return Some(Arc::new(|data: &NodeData| {
                Kernel::Bitwise(match setting(data, "op", "&") {
                    "|" => BitOp::Or,
                    "^" => BitOp::Xor,
                    _ => BitOp::And,
                })
            }));
        }
        "bitwise-not" => unary(UnaryOp::BitwiseNot),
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
        kernel.apply(
            &ins,
            &indices,
            ctx.output_type.into(),
            input.into(),
            &mut out,
        );
        kernel
            .outputs()
            .iter()
            .zip(out)
            .map(|(id, value)| ((*id).to_owned(), value.to_vec()))
            .collect()
    })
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
        assert_eq!(coerce(&[4_294_967_295.0], WgslType::I32), vec![-1.0]);
        assert_eq!(coerce(&[-1.0], WgslType::U32), vec![4_294_967_295.0]);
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
