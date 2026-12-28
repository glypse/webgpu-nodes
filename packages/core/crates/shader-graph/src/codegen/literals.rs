use super::program::UniformScalar;
use crate::types::{InputValue, ScalarKind, WgslType, scalar_number_of};
use std::rc::Rc;

/// WGSL identifiers can't contain characters like the dashes of a UUID.
pub fn ident_suffix(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    push_ident_suffix(&mut out, id);
    out
}

/// Appends `ident_suffix(id)` to `out`: every character but ASCII letters,
/// digits and `_` becomes one `_`.
pub(crate) fn push_ident_suffix(out: &mut String, id: &str) {
    if id.is_ascii() {
        // Runs of kept characters are copied whole.
        let mut run = 0;
        for (at, b) in id.bytes().enumerate() {
            if !(b.is_ascii_alphanumeric() || b == b'_') {
                out.push_str(&id[run..at]);
                out.push('_');
                run = at + 1;
            }
        }
        out.push_str(&id[run..]);
    } else {
        out.extend(id.chars().map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        }));
    }
}

pub(crate) fn number(n: f64) -> String {
    if n != 0.0 && (n.abs() >= 1e15 || n.abs() < 1e-6) {
        format!("{n:e}")
    } else {
        format!("{n}")
    }
}

fn scalar_literal(kind: ScalarKind, value: Option<f64>) -> String {
    let n = scalar_number_of(kind, value);
    match kind {
        ScalarKind::Bool => if n == 1.0 { "true" } else { "false" }.to_owned(),
        // A float literal is written as one, even when it's integral. WGSL constant
        // evaluation has no signed zero, so `-0.0` would fold to `+0.0`: a negative
        // zero is written as its bit pattern instead.
        ScalarKind::F32 => {
            if n == 0.0 && n.is_sign_negative() {
                return "bitcast<f32>(0x80000000u)".to_owned();
            }
            let text = number(n);
            let text = if text.contains(['.', 'e']) {
                text
            } else {
                format!("{text}.0")
            };
            format!("f32({text})")
        }
        ScalarKind::I32 | ScalarKind::U32 => format!("{}({})", kind.name(), number(n)),
    }
}

/// Format a stored input value as a WGSL literal of `ty`.
pub fn format_wgsl_literal(ty: WgslType, value: Option<&InputValue>) -> String {
    let kind = ty.kind();
    let components = ty.components();
    if components == 1 {
        return scalar_literal(kind, value.map(|v| v.component(0)));
    }
    match value {
        None => ty.zero(),
        Some(InputValue::Vector(v)) => {
            let parts: Vec<String> = (0..components)
                .map(|i| scalar_literal(kind, v.component(i).map(|s| s.as_f64())))
                .collect();
            format!("{}({})", ty.wgsl_name(), parts.join(", "))
        }
        Some(scalar) => {
            format!(
                "{}({})",
                ty.wgsl_name(),
                scalar_literal(kind, Some(scalar.component(0)))
            )
        }
    }
}

/// A uniform's value: its components, exact in f64 (an i32 or u32 is an
/// integer there, an f32 is already rounded to f32), and the scalar of the
/// block field that holds them. Bools are u32 0 or 1.
#[derive(Clone, Debug, PartialEq)]
pub struct UniformValue {
    pub scalar: UniformScalar,
    pub values: Vec<f64>,
}

impl UniformValue {
    pub fn components(&self) -> usize {
        self.values.len()
    }
}

/// The uniform holding `value`, read as `target`.
pub fn uniform_value(target: WgslType, value: Option<&InputValue>) -> UniformValue {
    let kind = target.kind();
    let values = (0..target.components())
        .map(|i| {
            let n = scalar_number_of(kind, value.map(|v| v.component(i)));
            if kind == ScalarKind::F32 {
                f64::from(n as f32)
            } else {
                n
            }
        })
        .collect();
    UniformValue {
        scalar: uniform_scalar(kind),
        values,
    }
}

/// The block field's scalar for a uniform of `kind`.
pub fn uniform_scalar(kind: ScalarKind) -> UniformScalar {
    match kind {
        ScalarKind::F32 => UniformScalar::F32,
        ScalarKind::I32 => UniformScalar::I32,
        ScalarKind::U32 | ScalarKind::Bool => UniformScalar::U32,
    }
}

/// The name of the uniform holding a node's unlinked input or own number.
pub fn uniform_name(node_id: &str, key: &str) -> String {
    let mut name = String::with_capacity(node_id.len() + key.len() + 3);
    name.push_str("u_");
    push_ident_suffix(&mut name, node_id);
    name.push('_');
    push_ident_suffix(&mut name, key);
    name
}

/// An unlinked input a uniform holds: the node and input it's read from, the
/// type it's read as, and the value a node without one stores.
#[derive(Clone, Debug, PartialEq)]
pub struct UniformInput {
    pub node: Rc<str>,
    pub input: Rc<str>,
    pub ty: WgslType,
    pub fallback: Option<InputValue>,
}

/// The key a uniform input is known by, for `UniformInput` lookups.
pub fn uniform_input_key(node: &str, input: &str) -> String {
    format!("{node}|{input}")
}

/// A node param's value as the number or vector a uniform holds.
pub fn param_value(components: &[f64]) -> InputValue {
    match components {
        [x] => InputValue::from(*x),
        _ => InputValue::vector(components),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integral_floats_are_written_as_floats() {
        assert_eq!(
            format_wgsl_literal(WgslType::F32, Some(&InputValue::from(1.0))),
            "f32(1.0)"
        );
        assert_eq!(
            format_wgsl_literal(WgslType::F32, Some(&InputValue::from(-2.0))),
            "f32(-2.0)"
        );
        assert_eq!(
            format_wgsl_literal(WgslType::F32, Some(&InputValue::from(0.5))),
            "f32(0.5)"
        );
        assert_eq!(
            format_wgsl_literal(WgslType::I32, Some(&InputValue::from(3.0))),
            "i32(3)"
        );
    }

    #[test]
    fn negative_zero_keeps_its_sign() {
        assert_eq!(
            format_wgsl_literal(WgslType::F32, Some(&InputValue::from(-0.0))),
            "bitcast<f32>(0x80000000u)"
        );
        assert_eq!(
            format_wgsl_literal(WgslType::F32, Some(&InputValue::from(0.0))),
            "f32(0.0)"
        );
    }
}
