//! Literals: numbers and booleans, folded at parse time as WGSL would fold them.

use shader_graph::types::{InputValue, ScalarValue, VectorValue, WgslType};

use crate::ast::{BinOp, Expr, ExprKind, UnOp};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Lit {
    Num(f64),
    Bool(bool),
}

impl Lit {
    pub(crate) fn scalar(self) -> ScalarValue {
        match self {
            Lit::Num(n) => ScalarValue::Num(n),
            Lit::Bool(b) => ScalarValue::Bool(b),
        }
    }
}

/// A numeric literal as written, its suffix (`u`, `i`, `f`, `h`) dropped. The
/// suffix doesn't change the value: the socket it feeds decides its type.
pub(crate) fn number(text: &str) -> Option<f64> {
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        let digits = hex.trim_end_matches(['u', 'i']);
        return u64::from_str_radix(digits, 16).ok().map(|n| n as f64);
    }
    text.trim_end_matches(['u', 'i', 'f', 'h']).parse().ok()
}

/// The literal `e` is, folding arithmetic and WGSL built-ins on literals.
pub(crate) fn fold(e: &Expr) -> Option<Lit> {
    match &e.kind {
        ExprKind::Number(text) => number(text).map(Lit::Num),
        ExprKind::Bool(b) => Some(Lit::Bool(*b)),
        ExprKind::Paren(inner) => fold(inner),
        ExprKind::Unary { op, operand } => match (op, fold(operand)?) {
            (UnOp::Neg, Lit::Num(n)) => Some(Lit::Num(-n)),
            (UnOp::Not, Lit::Bool(b)) => Some(Lit::Bool(!b)),
            _ => None,
        },
        ExprKind::Binary { op, lhs, rhs } => {
            let (Lit::Num(a), Lit::Num(b)) = (fold(lhs)?, fold(rhs)?) else {
                return None;
            };
            let n = match op {
                BinOp::Add => a + b,
                BinOp::Sub => a - b,
                BinOp::Mul => a * b,
                BinOp::Div => a / b,
                BinOp::Rem => a % b,
                _ => return None,
            };
            n.is_finite().then_some(Lit::Num(n))
        }
        ExprKind::Call { callee, args, .. } => {
            let values: Vec<Lit> = args.iter().map(|a| fold(&a.value)).collect::<Option<_>>()?;
            let nums: Vec<f64> = values
                .iter()
                .map(|v| match v {
                    Lit::Num(n) => Some(*n),
                    Lit::Bool(_) => None,
                })
                .collect::<Option<_>>()?;
            fold_call(&callee.text, &nums).map(Lit::Num)
        }
        _ => None,
    }
}

/// WGSL built-ins and conversions of numbers.
fn fold_call(name: &str, args: &[f64]) -> Option<f64> {
    let one = |f: fn(f64) -> f64| match args {
        [x] => Some(f(*x)),
        _ => None,
    };
    let two = |f: fn(f64, f64) -> f64| match args {
        [x, y] => Some(f(*x, *y)),
        _ => None,
    };
    match name {
        "abs" => one(f64::abs),
        "sign" => one(|x| if x == 0.0 { 0.0 } else { x.signum() }),
        "floor" => one(f64::floor),
        "ceil" => one(f64::ceil),
        "fract" => one(|x| x - x.floor()),
        "sqrt" => one(f64::sqrt),
        "sin" => one(f64::sin),
        "cos" => one(f64::cos),
        "exp" => one(f64::exp),
        "log" => one(f64::ln),
        "min" => two(f64::min),
        "max" => two(f64::max),
        "pow" => two(f64::powf),
        "f32" => one(|x| x),
        "i32" | "u32" => one(f64::trunc),
        _ => None,
    }
}

/// The value a constructor of literals makes: `vec3f(1, 2, 3)` is a vector,
/// `vec4f(0)` splats its one component, `f32(2u)` is a number.
pub(crate) fn constructed(ty: WgslType, args: &[Lit]) -> Result<InputValue, String> {
    let components = ty.components();
    let is_vector = components > 1;
    let convert = |lit: Lit| -> Lit {
        match (ty, lit) {
            (WgslType::I32 | WgslType::U32, Lit::Num(n)) => Lit::Num(n.trunc()),
            _ => lit,
        }
    };
    let values: Vec<Lit> = args.iter().map(|lit| convert(*lit)).collect();
    if !is_vector {
        return match values.as_slice() {
            [lit] => Ok(match *lit {
                Lit::Num(n) => InputValue::Scalar(ScalarValue::Num(n)),
                Lit::Bool(b) => InputValue::Scalar(ScalarValue::Bool(b)),
            }),
            _ => Err(format!("{ty} takes one value, given {}", values.len())),
        };
    }
    match values.as_slice() {
        [lit] => Ok(InputValue::Scalar(lit.scalar())),
        many if many.len() == components => {
            let mut vector = VectorValue::default();
            for (i, lit) in many.iter().enumerate() {
                vector.set(i, lit.scalar());
            }
            Ok(InputValue::Vector(vector))
        }
        many => Err(format!(
            "{ty} takes {components} values or one, given {}",
            many.len()
        )),
    }
}

/// The type and the literal arguments of a constructor of literals such as
/// `vec2f(0.5, 0.5)`, or `None` for anything else.
pub(crate) fn constructor_literal(e: &Expr) -> Option<(WgslType, Vec<Lit>)> {
    let ExprKind::Call {
        callee,
        type_args,
        args,
    } = &e.kind
    else {
        return None;
    };
    if !type_args.is_empty() {
        return None;
    }
    let ty = WgslType::from_id(&callee.text).filter(|t| *t != WgslType::Texture)?;
    let lits = args
        .iter()
        .map(|arg| match arg.name {
            Some(_) => None,
            None => fold(&arg.value),
        })
        .collect::<Option<Vec<_>>>()?;
    Some((ty, lits))
}
