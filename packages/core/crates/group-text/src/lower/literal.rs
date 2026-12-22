//! Literals: numbers and booleans, folded at parse time as WGSL folds them.
//! An unsuffixed integer is abstract, folded in i64, until a suffix or what it
//! meets gives it a type; a number with a point is folded in f64. What WGSL
//! refuses in a constant expression is a fault here. A folded value is checked
//! against the type of the socket it feeds, and stored as its f64 value: the
//! one rounding to f32 happens in codegen.

use group_builder::Operand;
use shader_graph::types::{
    InputValue, ScalarKind, ScalarValue, VectorValue, WgslType, make_type, states_a_type,
};

use crate::ast::{BinOp, Expr, ExprKind, UnOp};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Lit {
    /// An abstract integer.
    Int(i64),
    Num(f64),
    Bool(bool),
    /// An i32 or u32, in range.
    Sized(WgslType, i64),
    Invalid(Fault),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Fault {
    Range(Option<WgslType>),
    DivZero,
    Mixed(WgslType, WgslType),
    Negate,
    Integers,
    NotFinite,
}

impl Fault {
    fn message(self) -> String {
        match self {
            Fault::Range(Some(ty)) => format!("the value doesn't fit in {ty}"),
            Fault::Range(None) => "the value is too big for an integer".to_owned(),
            Fault::DivZero => "a constant can't be divided by zero".to_owned(),
            Fault::Mixed(a, b) => format!("{a} and {b} don't mix; convert one of them"),
            Fault::Negate => "a u32 can't be negated".to_owned(),
            Fault::Integers => "this function takes floats, not u32 or i32".to_owned(),
            Fault::NotFinite => "the result isn't a finite number".to_owned(),
        }
    }
}

/// `value` as the integer type `ty`, or the fault of one out of its range.
fn sized(ty: WgslType, value: i64) -> Lit {
    let fits = if ty == WgslType::I32 {
        i32::try_from(value).is_ok()
    } else {
        u32::try_from(value).is_ok()
    };
    if fits {
        Lit::Sized(ty, value)
    } else {
        Lit::Invalid(Fault::Range(Some(ty)))
    }
}

impl Lit {
    pub(crate) fn scalar(self) -> ScalarValue {
        match self {
            Lit::Int(i) | Lit::Sized(_, i) => ScalarValue::Num(i as f64),
            Lit::Num(n) => ScalarValue::Num(n),
            Lit::Bool(b) => ScalarValue::Bool(b),
            // Every use checks the literal before storing it.
            Lit::Invalid(_) => ScalarValue::Num(0.0),
        }
    }

    /// The number a literal is, when it is one.
    pub(crate) fn as_f64(self) -> Option<f64> {
        match self {
            Lit::Int(i) | Lit::Sized(_, i) => Some(i as f64),
            Lit::Num(n) => Some(n),
            Lit::Bool(_) | Lit::Invalid(_) => None,
        }
    }

    /// The whole number an integer literal is, abstract or not.
    pub(crate) fn as_int(self) -> Option<i64> {
        match self {
            Lit::Int(i) | Lit::Sized(_, i) => Some(i),
            _ => None,
        }
    }

    pub(crate) fn fault(self) -> Option<String> {
        match self {
            Lit::Invalid(fault) => Some(fault.message()),
            _ => None,
        }
    }

    fn describe(self) -> String {
        match self {
            Lit::Int(i) | Lit::Sized(_, i) => i.to_string(),
            Lit::Num(n) => format!("{n}"),
            Lit::Bool(b) => b.to_string(),
            Lit::Invalid(fault) => fault.message(),
        }
    }
}

/// A numeric literal as written. Integers (no point, no exponent, no `f` or `h`
/// suffix) are abstract without a `u` or `i` suffix.
pub(crate) fn number(text: &str) -> Option<Lit> {
    let ty = if text.ends_with('u') {
        Some(WgslType::U32)
    } else if text.ends_with('i') {
        Some(WgslType::I32)
    } else {
        None
    };
    let body = text.trim_end_matches(['u', 'i']);
    let integer = if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        Some(i64::from_str_radix(hex, 16).ok())
    } else if !body.is_empty() && body.chars().all(|c| c.is_ascii_digit()) {
        Some(body.parse::<i64>().ok())
    } else {
        None
    };
    match (integer, ty) {
        (Some(Some(i)), Some(ty)) => Some(sized(ty, i)),
        (Some(Some(i)), None) => Some(Lit::Int(i)),
        (Some(None), ty) => Some(Lit::Invalid(Fault::Range(ty))),
        (None, _) => body.trim_end_matches(['f', 'h']).parse().ok().map(Lit::Num),
    }
}

/// The literal `e` is, folding arithmetic and WGSL built-ins on literals.
pub(crate) fn fold(e: &Expr) -> Option<Lit> {
    match &e.kind {
        ExprKind::Number(text) => number(text),
        ExprKind::Bool(b) => Some(Lit::Bool(*b)),
        ExprKind::Paren(inner) => fold(inner),
        ExprKind::Unary { op, operand } => match (op, fold(operand)?) {
            (UnOp::Neg | UnOp::Not, fault @ Lit::Invalid(_)) => Some(fault),
            (UnOp::Neg, Lit::Int(i)) => Some(match i.checked_neg() {
                Some(n) => Lit::Int(n),
                None => Lit::Invalid(Fault::Range(None)),
            }),
            (UnOp::Neg, Lit::Sized(WgslType::U32, _)) => Some(Lit::Invalid(Fault::Negate)),
            (UnOp::Neg, Lit::Sized(ty, i)) => Some(sized(ty, -i)),
            (UnOp::Neg, Lit::Num(n)) => Some(Lit::Num(-n)),
            (UnOp::Not, Lit::Bool(b)) => Some(Lit::Bool(!b)),
            _ => None,
        },
        ExprKind::Binary { op, lhs, rhs } => fold_binary(*op, fold(lhs)?, fold(rhs)?),
        ExprKind::Call { callee, args, .. } => {
            let values: Vec<Lit> = args.iter().map(|a| fold(&a.value)).collect::<Option<_>>()?;
            fold_call(&callee.text, &values)
        }
        _ => None,
    }
}

fn fold_binary(op: BinOp, a: Lit, b: Lit) -> Option<Lit> {
    if !matches!(
        op,
        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
    ) {
        return None;
    }
    let ty = match common_type(&[a, b])? {
        Ok(ty) => ty,
        Err(fault) => return Some(Lit::Invalid(fault)),
    };
    if let (Some(a), Some(b)) = (a.as_int(), b.as_int()) {
        if b == 0 && matches!(op, BinOp::Div | BinOp::Rem) {
            return Some(Lit::Invalid(Fault::DivZero));
        }
        // i32's one overflowing division, which i64 holds.
        if ty == Some(WgslType::I32) && a == i64::from(i32::MIN) && b == -1 && op == BinOp::Rem {
            return Some(Lit::Invalid(Fault::Range(ty)));
        }
        let exact = match op {
            BinOp::Add => a.checked_add(b),
            BinOp::Sub => a.checked_sub(b),
            BinOp::Mul => a.checked_mul(b),
            BinOp::Div => a.checked_div(b),
            _ => a.checked_rem(b),
        };
        return Some(match (exact, ty) {
            (Some(i), Some(ty)) => sized(ty, i),
            (Some(i), None) => Lit::Int(i),
            (None, ty) => Lit::Invalid(Fault::Range(ty)),
        });
    }
    let (a, b) = (a.as_f64()?, b.as_f64()?);
    if b == 0.0 && matches!(op, BinOp::Div | BinOp::Rem) {
        return Some(Lit::Invalid(Fault::DivZero));
    }
    let n = match op {
        BinOp::Add => a + b,
        BinOp::Sub => a - b,
        BinOp::Mul => a * b,
        BinOp::Div => a / b,
        _ => a % b,
    };
    Some(finite(n))
}

/// The integer type the operands share, `None` when they're all abstract or
/// floats. Outer `None` for operands that aren't numbers.
fn common_type(values: &[Lit]) -> Option<Result<Option<WgslType>, Fault>> {
    let mut found = None;
    for value in values {
        match value {
            Lit::Invalid(fault) => return Some(Err(*fault)),
            Lit::Bool(_) => return None,
            Lit::Sized(ty, _) => match found {
                Some(other) if other != *ty => return Some(Err(Fault::Mixed(other, *ty))),
                _ => found = Some(*ty),
            },
            _ => {}
        }
    }
    if let Some(ty) = found
        && values.iter().any(|v| matches!(v, Lit::Num(_)))
    {
        return Some(Err(Fault::Mixed(ty, WgslType::F32)));
    }
    Some(Ok(found))
}

fn finite(n: f64) -> Lit {
    if n.is_finite() {
        Lit::Num(n)
    } else {
        Lit::Invalid(Fault::NotFinite)
    }
}

/// `ty(lit)`, WGSL's explicit conversion of a number to an integer or f32.
fn convert(ty: WgslType, lit: Lit) -> Lit {
    match (ty, lit) {
        (_, Lit::Invalid(_) | Lit::Bool(_)) => lit,
        (WgslType::F32, Lit::Num(n)) => Lit::Num(n),
        (WgslType::F32, Lit::Int(i) | Lit::Sized(_, i)) => Lit::Num(f64::from(i as f32)),
        // Between i32 and u32 the bits are kept.
        (WgslType::U32, Lit::Sized(WgslType::I32, i)) => Lit::Sized(ty, i64::from(i as u32)),
        (WgslType::I32, Lit::Sized(WgslType::U32, i)) => Lit::Sized(ty, i64::from(i as u32 as i32)),
        (_, Lit::Int(i) | Lit::Sized(_, i)) => sized(ty, i),
        (_, Lit::Num(n)) if n.abs() < 9.2e18 => sized(ty, n.trunc() as i64),
        (_, Lit::Num(_)) => Lit::Invalid(Fault::Range(Some(ty))),
    }
}

/// WGSL built-ins and conversions of numbers.
fn fold_call(name: &str, args: &[Lit]) -> Option<Lit> {
    let conversion = match name {
        "i32" => Some(WgslType::I32),
        "u32" => Some(WgslType::U32),
        "f32" => Some(WgslType::F32),
        _ => None,
    };
    if let Some(ty) = conversion {
        return match args {
            [lit @ Lit::Invalid(_)] => Some(*lit),
            [Lit::Bool(_)] => None,
            [lit] => Some(convert(ty, *lit)),
            _ => None,
        };
    }
    let floats: Option<fn(f64, f64) -> f64> = match name {
        "abs" => Some(|x, _| x.abs()),
        "sign" => Some(|x, _| if x == 0.0 { 0.0 } else { x.signum() }),
        "floor" => Some(|x, _| x.floor()),
        "ceil" => Some(|x, _| x.ceil()),
        "fract" => Some(|x, _| x - x.floor()),
        "sqrt" => Some(|x, _| x.sqrt()),
        "sin" => Some(|x, _| x.sin()),
        "cos" => Some(|x, _| x.cos()),
        "exp" => Some(|x, _| x.exp()),
        "log" => Some(|x, _| x.ln()),
        "min" => Some(f64::min),
        "max" => Some(f64::max),
        "pow" => Some(f64::powf),
        _ => None,
    };
    let apply = floats?;
    let arity = if matches!(name, "min" | "max" | "pow") {
        2
    } else {
        1
    };
    if args.len() != arity {
        return None;
    }
    let ty = match common_type(args)? {
        Ok(ty) => ty,
        Err(fault) => return Some(Lit::Invalid(fault)),
    };
    // These keep integers as they are.
    let ints: Option<Vec<i64>> = args.iter().map(|a| a.as_int()).collect();
    if let Some(ints) = ints {
        let kept = match (name, ints.as_slice()) {
            ("min", [a, b]) => Some(*a.min(b)),
            ("max", [a, b]) => Some(*a.max(b)),
            // abs(i32::MIN) is itself in WGSL.
            ("abs", [a]) if ty == Some(WgslType::I32) && *a == i64::from(i32::MIN) => Some(*a),
            ("abs", [a]) => a.checked_abs(),
            ("sign", [a]) if ty != Some(WgslType::U32) => Some(a.signum()),
            _ => None,
        };
        if let Some(i) = kept {
            return Some(match ty {
                Some(ty) => sized(ty, i),
                None => Lit::Int(i),
            });
        }
    }
    if ty.is_some() {
        return Some(Lit::Invalid(Fault::Integers));
    }
    let x = args.first()?.as_f64()?;
    let y = args.get(1).map_or(Some(0.0), |a| a.as_f64())?;
    Some(finite(apply(x, y)))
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
    if let Some(fault) = lit.fault() {
        return Err(fault);
    }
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
                Lit::Int(i) | Lit::Sized(_, i) => Some(i),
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
            Some(n) if lit.as_int().is_some() && f64::from(n as f32) != n => {
                Err(format!("{} can't be held exactly in {ty}", describe()))
            }
            // A large whole number is stored as the f32 it is: written without a
            // point, as it may be, it reads as an integer, which has to be one.
            Some(n) if (n as f32).is_finite() => Ok(Lit::Num(
                if lit.as_int().is_none()
                    && n.fract() == 0.0
                    && n.abs() > 16_777_216.0
                    && n.abs() <= f64::from(u32::MAX)
                {
                    f64::from(n as f32)
                } else {
                    n
                },
            )),
            _ => Err(format!("{} doesn't fit in {ty}", describe())),
        },
    }
}

/// The value a constructor of literals makes: `vec3f(1, 2, 3)` is a vector,
/// `vec4f(0)` splats its one component, `f32(2u)` is a number.
pub(crate) fn constructed(ty: WgslType, args: &[Lit]) -> Result<InputValue, String> {
    let components = ty.components();
    let is_vector = components > 1;
    // A scalar constructor converts; a vector's components only have to fit.
    let values: Vec<Lit> = args
        .iter()
        .map(|lit| {
            let lit = if is_vector || ty == WgslType::Bool {
                *lit
            } else {
                convert(ty, *lit)
            };
            fit(lit, element(ty))
        })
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

/// The operand a folded literal is, carrying the type it was written with.
pub(crate) fn operand(lit: Lit) -> Operand {
    let value = InputValue::Scalar(lit.scalar());
    match lit {
        Lit::Sized(ty, _) => Operand::Stated(value, Some(ty)),
        Lit::Int(i) if f64::from(i as f32) != i as f64 => Operand::Stated(value, None),
        _ => Operand::Value(value),
    }
}

/// The operand a constructor of literals is, carrying its type.
pub(crate) fn constructed_operand(ty: WgslType, args: &[Lit]) -> Result<Operand, String> {
    let value = constructed(ty, args)?;
    Ok(if states_a_type(ty) {
        Operand::Stated(value, Some(ty))
    } else {
        Operand::Value(value)
    })
}

/// The type `e` is written with: a suffix's, a constructor's, a bool's.
pub(crate) fn stated_type(e: &Expr) -> Option<WgslType> {
    match &e.kind {
        ExprKind::Paren(inner) => stated_type(inner),
        _ => constructor_literal(e)
            .map(|(ty, _)| ty)
            .or_else(|| match fold(e)? {
                Lit::Sized(ty, _) => Some(ty),
                Lit::Bool(_) => Some(WgslType::Bool),
                _ => None,
            }),
    }
}

/// The type of `width` components of a literal of type `ty`.
pub(crate) fn resized(ty: WgslType, width: usize) -> WgslType {
    make_type(ty.kind(), width)
}
