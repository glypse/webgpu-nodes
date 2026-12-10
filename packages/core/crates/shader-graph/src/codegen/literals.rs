use crate::types::{InputValue, ScalarKind, WgslType, scalar_number_of};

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
        out.extend(id.bytes().map(|b| {
            if b.is_ascii_alphanumeric() || b == b'_' {
                b as char
            } else {
                '_'
            }
        }));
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
        // A float literal is written as one, even when it's integral.
        ScalarKind::F32 => {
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

/// A uniform's value: its f32 components. Uniforms are always floats,
/// converted to the input's type in the shader.
#[derive(Clone, Debug, PartialEq)]
pub struct UniformValue(pub Vec<f32>);

impl UniformValue {
    pub fn components(&self) -> usize {
        self.0.len()
    }
}

/// The uniform holding `value`, read as `target`.
pub fn uniform_value(target: WgslType, value: Option<&InputValue>) -> UniformValue {
    let kind = target.kind();
    UniformValue(
        (0..target.components())
            .map(|i| scalar_number_of(kind, value.map(|v| v.component(i))) as f32)
            .collect(),
    )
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
    pub node: String,
    pub input: String,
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
}
