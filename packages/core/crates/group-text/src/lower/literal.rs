//! Literals: numbers and booleans, folded at parse time as WGSL would fold them.
//! Integer literals fold in i64 and the rest in f64. A folded value is checked
//! against the type of the socket it feeds, and stored as its f64 value: the
//! one rounding to f32 happens in codegen.

use shader_graph::types::{InputValue, ScalarKind, ScalarValue, VectorValue, WgslType};

use crate::ast::{BinOp, Expr, ExprKind, UnOp};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Lit {
    Int(i64),
    Num(f64),
    Bool(bool),
}

impl Lit {
    pub(crate) fn scalar(self) -> ScalarValue {
        match self {
            Lit::Int(i) => ScalarValue::Num(i as f64),
            Lit::Num(n) => ScalarValue::Num(n),
            Lit::Bool(b) => ScalarValue::Bool(b),
        }
    }

    /// The number a literal is, when it is one.
    pub(crate) fn as_f64(self) -> Option<f64> {
        match self {
            Lit::Int(i) => Some(i as f64),
            Lit::Num(n) => Some(n),
            Lit::Bool(_) => None,
        }
    }

    fn describe(self) -> String {
        match self {
            Lit::Int(i) => i.to_string(),
            Lit::Num(n) => format!("{n}"),
            Lit::Bool(b) => b.to_string(),
        }
    }
}

/// A numeric literal as written. Integers (no point, no exponent, no `f` or `h`
/// suffix) are integers; the `u` and `i` suffixes don't change the value, the
/// socket it feeds decides its type.
pub(crate) fn number(text: &str) -> Option<Lit> {
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        let digits = hex.trim_end_matches(['u', 'i']);
        return match i64::from_str_radix(digits, 16) {
            Ok(i) => Some(Lit::Int(i)),
            Err(_) => u64::from_str_radix(digits, 16)
                .ok()
                .map(|n| Lit::Num(n as f64)),
        };
    }
    let body = text.trim_end_matches(['u', 'i']);
    if !body.is_empty()
        && body.chars().all(|c| c.is_ascii_digit())
        && let Ok(i) = body.parse::<i64>()
    {
        return Some(Lit::Int(i));
    }
    body.trim_end_matches(['f', 'h']).parse().ok().map(Lit::Num)
}

/// The literal `e` is, folding arithmetic and WGSL built-ins on literals.
pub(crate) fn fold(e: &Expr) -> Option<Lit> {
    match &e.kind {
        ExprKind::Number(text) => number(text),
        ExprKind::Bool(b) => Some(Lit::Bool(*b)),
        ExprKind::Paren(inner) => fold(inner),
        ExprKind::Unary { op, operand } => match (op, fold(operand)?) {
            (UnOp::Neg, Lit::Int(i)) => Some(match i.checked_neg() {
                Some(n) => Lit::Int(n),
                None => Lit::Num(-(i as f64)),
            }),
            (UnOp::Neg, Lit::Num(n)) => Some(Lit::Num(-n)),
            (UnOp::Not, Lit::Bool(b)) => Some(Lit::Bool(!b)),
            _ => None,
        },
        ExprKind::Binary { op, lhs, rhs } => {
            let (a, b) = (fold(lhs)?, fold(rhs)?);
            if let (Lit::Int(a), Lit::Int(b)) = (a, b) {
                let exact = match op {
                    BinOp::Add => a.checked_add(b),
                    BinOp::Sub => a.checked_sub(b),
                    BinOp::Mul => a.checked_mul(b),
                    BinOp::Div => a.checked_div(b),
                    BinOp::Rem => a.checked_rem(b),
                    _ => return None,
                };
                if let Some(i) = exact {
                    return Some(Lit::Int(i));
                }
            }
            let (Some(a), Some(b)) = (a.as_f64(), b.as_f64()) else {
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
            let nums: Vec<f64> = values.iter().map(|v| v.as_f64()).collect::<Option<_>>()?;
            match (callee.text.as_str(), nums.as_slice()) {
                ("i32" | "u32", [x]) if x.is_finite() => Some(Lit::Int(x.trunc() as i64)),
                (name, _) => fold_call(name, &nums).map(Lit::Num),
            }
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
        _ => None,
    }
}

/// The scalar type of a WGSL type: what each of its components is.
pub(crate) fn element(ty: WgslType) -> WgslType {
    match ty.kind() {
        ScalarKind::F32 => WgslType::F32,
        ScalarKind::I32 => WgslType::I32,
        ScalarKind::U32 => WgslType::U32,
        ScalarKind::Bool => WgslType::Bool,
    }
}

/// `lit` as a value of the scalar type `ty`, or why it doesn't fit it: an
/// integer type takes integers in range, and an f32 takes numbers that round to
/// a finite f32. The value keeps its f64 form.
pub(crate) fn fit(lit: Lit, ty: WgslType) -> Result<Lit, String> {
    let describe = || lit.describe();
    match (ty, lit) {
        (WgslType::Bool, Lit::Bool(_)) => Ok(lit),
        (WgslType::Bool, _) | (_, Lit::Bool(_)) => Err(format!("{} isn't a {ty}", describe())),
        (WgslType::I32, _) | (WgslType::U32, _) => {
            let (low, high) = if ty == WgslType::I32 {
                (i64::from(i32::MIN), i64::from(i32::MAX))
            } else {
                (0, i64::from(u32::MAX))
            };
            let value = match lit {
                Lit::Int(i) => Some(i),
                Lit::Num(n) if n.fract() == 0.0 && n.abs() < 9.2e18 => Some(n as i64),
                _ => None,
            };
            match value {
                Some(i) if (low..=high).contains(&i) => Ok(Lit::Int(i)),
                Some(_) => Err(format!("{} doesn't fit in {ty}", describe())),
                None => Err(format!(
                    "{} isn't a whole number, so it can't be {ty}",
                    describe()
                )),
            }
        }
        _ => match lit.as_f64() {
            Some(n) if (n as f32).is_finite() => Ok(Lit::Num(n)),
            _ => Err(format!("{} doesn't fit in {ty}", describe())),
        },
    }
}

/// The value a constructor of literals makes: `vec3f(1, 2, 3)` is a vector,
/// `vec4f(0)` splats its one component, `f32(2u)` is a number.
pub(crate) fn constructed(ty: WgslType, args: &[Lit]) -> Result<InputValue, String> {
    let components = ty.components();
    let is_vector = components > 1;
    let values: Vec<Lit> = args
        .iter()
        .map(|lit| fit(*lit, element(ty)))
        .collect::<Result<_, _>>()?;
    if !is_vector {
        return match values.as_slice() {
            [lit] => Ok(InputValue::Scalar(lit.scalar())),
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
