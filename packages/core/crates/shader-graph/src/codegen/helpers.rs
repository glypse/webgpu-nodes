use std::collections::BTreeMap;

use crate::types::{HelperName, ScalarKind, WgslType, select_expr};

// WGSL built-ins (sin, min, clamp, ...) and operators already work on every
// vector type. Helpers cover the gaps: guarded division / modulo / pow that
// must not produce inf/NaN (or shader-creation errors on constant operands).
// Each helper is overloaded per concrete type; the code generator records the
// requests and only emits the overloads the shader actually uses.

/// The body of `op` for `ty`. Integers are computed lane by lane, so no
/// vector select reaches GLSL (see `select_expr`), and the cases GLSL leaves
/// undefined are written out: `%` on negative operands, `/` overflowing at
/// `MIN / -1` (WGSL wraps it to `MIN`).
fn body(op: HelperName, ty: WgslType) -> String {
    let t = ty.wgsl_name();
    let kind = ty.kind();
    if matches!(op, HelperName::SafeDiv | HelperName::SafeMod)
        && matches!(kind, ScalarKind::I32 | ScalarKind::U32)
    {
        let lane = |s: &str| int_lane(op, kind, s);
        if ty.components() == 1 {
            return lane("");
        }
        let lanes: Vec<String> = ["x", "y", "z", "w"][..ty.components()]
            .iter()
            .map(|s| lane(&format!(".{s}")))
            .collect();
        return format!("{t}({})", lanes.join(", "));
    }
    let (value, fallback) = match op {
        HelperName::SafeDiv => ("a / b".to_owned(), format!("{t}()")),
        HelperName::SafeMod => ("a % b".to_owned(), format!("{t}()")),
        // x^0 = 1, where WGSL may give NaN.
        HelperName::SafePow => ("pow(a, b)".to_owned(), format!("{t}(1)")),
    };
    select_expr(
        ty,
        &value,
        &fallback,
        &format!("b == {t}()"),
        ty.components() > 1,
    )
}

/// One lane of an integer `safeDiv` or `safeMod`, over `a{s}` and `b{s}`: a zero divisor gives 0.
fn int_lane(op: HelperName, kind: ScalarKind, s: &str) -> String {
    let (a, b) = (format!("a{s}"), format!("b{s}"));
    let zero = kind.zero();
    let guarded = |e: String| format!("select({e}, {zero}, {b} == {zero})");
    let quotient = match kind {
        ScalarKind::I32 => format!("select({a} / {b}, -{a}, {b} == -1i)"),
        _ => format!("{a} / {b}"),
    };
    match op {
        HelperName::SafeMod => match kind {
            ScalarKind::I32 => guarded(format!("{a} - {} * {b}", guarded(quotient))),
            _ => guarded(format!("{a} % {b}")),
        },
        _ => guarded(quotient),
    }
}

fn prefix(op: HelperName) -> &'static str {
    match op {
        HelperName::SafeDiv => "safeDiv",
        HelperName::SafeMod => "safeMod",
        HelperName::SafePow => "safePow",
    }
}

/// The name of a helper's overload for `ty`.
pub fn helper_fn_name(op: HelperName, ty: WgslType) -> String {
    let id = ty.id();
    let (head, tail) = id.split_at(1);
    format!("{}{}{tail}", prefix(op), head.to_uppercase())
}

fn emit_helper(op: HelperName, ty: WgslType) -> String {
    let t = ty.wgsl_name();
    format!(
        "fn {}(a: {t}, b: {t}) -> {t} {{\n  return {};\n}}",
        helper_fn_name(op, ty),
        body(op, ty)
    )
}

/// Collects the helper overloads and functions requested while generating one shader.
#[derive(Default)]
pub struct HelperRegistry {
    used: BTreeMap<String, (HelperName, WgslType)>,
    functions: BTreeMap<String, String>,
}

impl HelperRegistry {
    pub fn use_helper(&mut self, op: HelperName, ty: WgslType) -> String {
        let name = helper_fn_name(op, ty);
        self.used.entry(name.clone()).or_insert((op, ty));
        name
    }

    /// Declare a function by name; the first source declared under it stays.
    pub fn define(&mut self, name: &str, source: &str) -> String {
        self.functions
            .entry(name.to_owned())
            .or_insert_with(|| source.to_owned());
        name.to_owned()
    }

    /// Every requested overload and function, in a stable (sorted) order.
    pub fn emit(&self) -> Vec<String> {
        let mut all: BTreeMap<&str, String> = BTreeMap::new();
        for (name, (op, ty)) in &self.used {
            all.insert(name, emit_helper(*op, *ty));
        }
        for (name, source) in &self.functions {
            all.insert(name, source.clone());
        }
        all.into_values().collect()
    }
}
