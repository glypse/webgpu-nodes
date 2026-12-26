//! Expressions: names, operators, swizzles and socket access.

use group_builder::{Operand, Ref};
use shader_graph::graph::group_text::variant_key;
use shader_graph::types::{EnumVariant, InputValue, WgslType, is_connection_compatible};

use super::literal::{self, element, fit, fold, resized, stated_type};
use super::nodes::{COMPONENTS, NodeSpec};
use super::{Lowerer, Role, Val, names};
use crate::ast::{BinOp, Expr, ExprKind, Ident, Pos, Span, UnOp};
use crate::error::{Code, Note, TextEdit};

/// The operands of a `+` or `*` chain, left to right: `a + b + c` is one Add.
fn chain<'e>(e: &'e Expr, op: BinOp, out: &mut Vec<&'e Expr>) {
    match &e.kind {
        ExprKind::Binary {
            op: inner,
            lhs,
            rhs,
        } if *inner == op => {
            chain(lhs, op, out);
            out.push(rhs);
        }
        _ => out.push(e),
    }
}

/// The node an operator makes, with the settings that pick its operation.
fn operator_spec(op: BinOp) -> NodeSpec {
    let (node, settings): (&str, &[(&str, &str)]) = match op {
        BinOp::Add => ("add", &[]),
        BinOp::Mul => ("mul", &[]),
        BinOp::Sub => ("sub", &[]),
        BinOp::Div => ("div", &[]),
        BinOp::Rem => ("mod", &[]),
        BinOp::Eq => ("compare", &[("op", "==")]),
        BinOp::Ne => ("compare", &[("op", "!=")]),
        BinOp::Lt => ("compare", &[("op", "<")]),
        BinOp::Le => ("compare", &[("op", "<=")]),
        BinOp::Gt => ("compare", &[("op", ">")]),
        BinOp::Ge => ("compare", &[("op", ">=")]),
        BinOp::AndAnd => ("boolean-math", &[("op", "and")]),
        BinOp::OrOr => ("boolean-math", &[("op", "or")]),
        BinOp::BitAnd => ("bitwise", &[("op", "&")]),
        BinOp::BitOr => ("bitwise", &[("op", "|")]),
        BinOp::BitXor => ("bitwise", &[("op", "^")]),
        BinOp::Shl => ("bit-shift", &[("op", "<<")]),
        BinOp::Shr => ("bit-shift", &[("op", ">>")]),
    };
    let mut spec = NodeSpec::new(node);
    for (key, value) in settings {
        spec.settings.push(((*key).to_owned(), (*value).to_owned()));
    }
    spec
}

impl Lowerer<'_> {
    pub(super) fn expr(&mut self, e: &Expr) -> Option<Val> {
        self.expr_labelled(e, None)
    }

    /// An expression whose node, when it makes one, is labelled `label`.
    pub(super) fn expr_labelled(&mut self, e: &Expr, label: Option<&str>) -> Option<Val> {
        if let Some(lit) = fold(e) {
            if label.is_some() {
                self.error(
                    e.pos,
                    Code::Type,
                    "a label names a node, and this is a literal",
                );
                return None;
            }
            if let Some(fault) = lit.fault() {
                self.error(e.pos, Code::Type, fault);
                return None;
            }
            return Some(Val::Op(literal::operand(lit)));
        }
        match &e.kind {
            ExprKind::Name(name) => {
                if label.is_some() {
                    self.error(
                        e.pos,
                        Code::Type,
                        "a label names a node, and this is a name",
                    );
                    return None;
                }
                self.name(name, e.pos)
            }
            ExprKind::Paren(inner) => self.expr_labelled(inner, label),
            ExprKind::Unary { op, operand } => self.unary(e.pos, *op, operand, label),
            ExprKind::Binary { op, lhs, rhs } => self.binary(e, *op, lhs, rhs, label),
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => self.call(e, callee, type_args, args, label),
            ExprKind::Member { base, member } => {
                if label.is_some() {
                    self.error(
                        e.pos,
                        Code::Type,
                        "a label names a node, and this is a socket",
                    );
                    return None;
                }
                self.member(e.pos, base, member)
            }
            ExprKind::Str(_) => {
                self.error(
                    e.pos,
                    Code::Syntax,
                    "a string isn't a value here; strings are for attributes and labels",
                );
                None
            }
            ExprKind::Number(_) | ExprKind::Bool(_) => None,
            ExprKind::List(_) => {
                self.error(
                    e.pos,
                    Code::Syntax,
                    "a list is only valid as a curve's `points` or a color ramp's `stops`; for an index switch, give it an index: `[a, b, c][i]`",
                );
                None
            }
            ExprKind::IndexSwitch { cases, index } => {
                self.index_switch(e.pos, cases, index, label.map(str::to_owned))
            }
            ExprKind::Match {
                scrutinee,
                ty,
                arms,
            } => self.match_expr(e, scrutinee, ty.as_ref(), arms, label.map(str::to_owned)),
            ExprKind::Render { attrs, body } => self.render(e.pos, attrs, body, label),
            ExprKind::Wgsl {
                compute,
                args,
                outputs,
                module,
                code,
            } => {
                let code = super::render::WgslCode {
                    module: module.as_deref(),
                    body: code,
                };
                self.wgsl(e.pos, compute.as_deref(), args, outputs, &code, label)
            }
        }
    }

    pub(super) fn not_yet(&mut self, pos: Pos, what: &str) -> Option<Val> {
        self.error(
            pos,
            Code::Unsupported,
            format!("{what} isn't implemented yet"),
        );
        None
    }

    /// The operand an expression gives where its socket takes the scalar `ty`: a literal
    /// is checked against it, and anything else is as `operand_of_expr`.
    pub(super) fn operand_as(&mut self, e: &Expr, ty: Option<WgslType>) -> Option<Operand> {
        let (Some(lit), Some(ty)) = (fold(e), ty) else {
            return self.operand_of_expr(e);
        };
        let narrowed = stated_type(e)
            .filter(|t| t.components() > ty.components())
            .map(|t| format!("a {t} doesn't fit in {ty}"));
        match narrowed.map_or_else(|| fit(lit, element(ty)), Err) {
            Ok(lit) => Some(Operand::Value(InputValue::Scalar(lit.scalar()))),
            Err(message) => {
                self.error(e.pos, Code::Type, message);
                None
            }
        }
    }

    /// Whether a bare `name` in an enum socket reads a binding rather than a
    /// variant: one holding a value the socket can be linked to, a single number.
    /// True where the value's type isn't known here.
    fn reads_number(&self, name: &str) -> bool {
        let Some(binding) = self.lookup(name) else {
            return self.existing_is_number(name);
        };
        if matches!(binding.role, Role::Element(_))
            || (matches!(binding.role, Role::Texel(_)) && !binding.assigned)
        {
            return false;
        }
        match &binding.val {
            Val::Op(op) => self.is_number(op),
            Val::Multi { any, outputs, .. } if outputs.len() == 1 => {
                self.is_number(&Operand::Ref(*any))
            }
            Val::Items { items, .. } if items.len() == 1 => {
                self.is_number(&Operand::Ref(items[0].1))
            }
            Val::Multi { .. } | Val::Items { .. } => false,
        }
    }

    /// Whether an operand is one number, as far as its type is known.
    fn is_number(&self, op: &Operand) -> bool {
        match op {
            Operand::Ref(r) => {
                *r == Ref::INVALID
                    || self
                        .g
                        .type_of(*r)
                        .is_none_or(|ty| is_connection_compatible(ty, WgslType::U32))
            }
            Operand::Value(value) | Operand::Stated(value, _) => {
                matches!(value, InputValue::Scalar(_))
            }
        }
    }

    /// Reports a comparison of the enum `e` names with `other` that can't hold.
    fn check_compared(&mut self, e: &Expr, other: &Operand, pos: Pos) -> Option<()> {
        if let ExprKind::Name(name) = &e.kind
            && self.lookup(name).is_some_and(|b| b.variants.is_some())
            && !self.is_number(other)
        {
            let message =
                format!("\"{name}\" is an enum: compare it with one of its variants or a number");
            self.error(pos, Code::Type, message);
            return None;
        }
        Some(())
    }

    /// The value of the variant `e` names, when `name` is read as that variant.
    fn as_variant(&mut self, e: &Expr, name: &str, value: i64) -> Option<Operand> {
        if self.reads_number(name) {
            return None;
        }
        if self.lookup(name).is_some() {
            self.variant_reads.push((e.pos, name.to_owned()));
        }
        Some(Operand::Value(InputValue::from(value)))
    }

    /// The operand an enum socket takes: a bare name of one of its variants means
    /// that variant unless it's bound to a number, and anything else is an operand
    /// as usual.
    pub(super) fn variant_operand(
        &mut self,
        e: &Expr,
        variants: &[EnumVariant],
        owner: &str,
        socket: &str,
    ) -> Option<Operand> {
        if let ExprKind::Name(name) = &e.kind {
            match variants.iter().find(|v| variant_key(v) == *name) {
                Some(variant) => {
                    if let Some(operand) = self.as_variant(e, name, variant.value) {
                        return Some(operand);
                    }
                }
                None if self.lookup(name).is_none() && !self.existing_is_number(name) => {
                    let choices: Vec<String> = variants.iter().map(variant_key).collect();
                    let hint = names::hint(name, &choices, "variants");
                    self.fail(
                        e.pos,
                        Code::UnknownOption,
                        format!("\"{name}\" isn't a variant of {owner}'s {socket}"),
                        hint,
                    );
                    return None;
                }
                None => {}
            }
        }
        self.operand_of_expr(e)
    }

    /// The operand an expression gives, failing for a node with several outputs.
    pub(super) fn operand_of_expr(&mut self, e: &Expr) -> Option<Operand> {
        let val = self.expr(e)?;
        self.operand(val, e.pos)
    }

    pub(super) fn operand(&mut self, val: Val, pos: Pos) -> Option<Operand> {
        match val {
            Val::Op(op) => Some(op),
            Val::Multi { any, outputs, .. } if outputs.len() == 1 => Some(Operand::Ref(any)),
            Val::Items { items, .. } if items.len() == 1 => Some(Operand::Ref(items[0].1)),
            Val::Items { node, items } => {
                let list: Vec<&str> = items.iter().map(|(n, _)| n.as_str()).collect();
                let first = list.first().copied().unwrap_or_default();
                self.error(
                    pos,
                    Code::Type,
                    format!(
                        "{} has several outputs ({}); read one by name, such as .{first}",
                        names::snake(&node),
                        list.join(", ")
                    ),
                );
                None
            }
            Val::Multi { node, outputs, .. } => {
                let list = outputs.join(", ");
                let first = outputs.first().cloned().unwrap_or_default();
                self.error(
                    pos,
                    Code::Type,
                    format!(
                        "{} has several outputs ({list}); read one by name, such as .{first}",
                        names::snake(&node)
                    ),
                );
                None
            }
        }
    }

    pub(super) fn name(&mut self, name: &str, pos: Pos) -> Option<Val> {
        if let Some(binding) = self.lookup(name) {
            if matches!(binding.role, Role::Element(_)) {
                self.fail(
                    pos,
                    Code::Type,
                    format!("\"{name}\" is a buffer this zone writes"),
                    "read it after the block, with read_buffer".to_owned(),
                );
                return None;
            }
            if matches!(binding.role, Role::Texel(_)) && !binding.assigned {
                self.fail(
                    pos,
                    Code::UnknownName,
                    format!("\"{name}\" is read before its value is given"),
                    "assign it earlier in the block".to_owned(),
                );
                return None;
            }
            return Some(binding.val.clone());
        }
        if let Some(val) = self.existing_value(name) {
            return Some(val);
        }
        if self
            .pending
            .iter()
            .any(|p| !p.assigned && p.name.text == name)
        {
            self.fail(
                pos,
                Code::UnknownName,
                format!("output \"{name}\" is read before its value is given"),
                "put the value on the declaring line".to_owned(),
            );
            return None;
        }
        if self.outputs.iter().any(|o| o == name) {
            self.fail(
                pos,
                Code::UnknownName,
                format!("\"{name}\" is an output, which isn't read as a value"),
                "bind its value with `let` to read it".to_owned(),
            );
            return None;
        }
        let choices: Vec<String> = self.bindings.iter().map(|b| b.name.clone()).collect();
        let hint = names::hint(name, &choices, "names");
        self.fail(
            pos,
            Code::UnknownName,
            format!("no name \"{name}\" in scope"),
            hint,
        );
        None
    }

    /// Reports `what`, with its fix when there is one.
    pub(super) fn fail(&mut self, pos: Pos, code: Code, what: String, fix: String) {
        let message = if fix.is_empty() {
            what
        } else {
            format!("{what}; {fix}")
        };
        self.error(pos, code, message);
    }

    fn unary(&mut self, pos: Pos, op: UnOp, operand: &Expr, label: Option<&str>) -> Option<Val> {
        let node = match op {
            UnOp::Neg => "negate",
            UnOp::Not => "not",
            UnOp::BitNot => "bitwise-not",
        };
        let value = self.operand_of_expr(operand)?;
        let mut spec = NodeSpec::new(node);
        spec.positional.push(value);
        spec.label = label.map(str::to_owned);
        self.add_node(pos, spec)
    }

    fn binary(
        &mut self,
        e: &Expr,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        label: Option<&str>,
    ) -> Option<Val> {
        let mut spec = operator_spec(op);
        spec.label = label.map(str::to_owned);
        match op {
            BinOp::Add | BinOp::Mul => {
                let mut operands = Vec::new();
                chain(e, op, &mut operands);
                for operand in operands {
                    spec.positional.push(self.operand_of_expr(operand)?);
                }
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let a = self.compare_operand(lhs, rhs)?;
                let b = self.compare_operand(rhs, lhs)?;
                self.check_compared(lhs, &b, rhs.pos)?;
                self.check_compared(rhs, &a, lhs.pos)?;
                spec.positional.push(a);
                spec.positional.push(b);
            }
            _ => {
                spec.positional.push(self.operand_of_expr(lhs)?);
                spec.positional.push(self.operand_of_expr(rhs)?);
            }
        }
        self.add_node(e.pos, spec)
    }

    /// `current op= value`: the operator node of a zone state's value and the
    /// assigned expression. A `+=` or `*=` chain takes the value's operands flat.
    pub(super) fn compound(
        &mut self,
        pos: Pos,
        op: BinOp,
        current: Operand,
        value: &Expr,
    ) -> Option<Val> {
        let mut spec = operator_spec(op);
        spec.positional.push(current);
        match op {
            BinOp::Add | BinOp::Mul => {
                let mut operands = Vec::new();
                chain(value, op, &mut operands);
                for operand in operands {
                    spec.positional.push(self.operand_of_expr(operand)?);
                }
            }
            _ => spec.positional.push(self.operand_of_expr(value)?),
        }
        self.add_node(pos, spec)
    }

    /// A side of a comparison. A name of a variant of the enum input it's compared
    /// with is that variant, unless it's bound to a number.
    fn compare_operand(&mut self, e: &Expr, other: &Expr) -> Option<Operand> {
        if let ExprKind::Name(variant) = &e.kind
            && let ExprKind::Name(enum_name) = &other.kind
            && let Some(variants) = self.lookup(enum_name).and_then(|b| b.variants.clone())
            && let Some((_, value)) = variants.variants.iter().find(|(n, _)| n == variant)
            && let Some(operand) = self.as_variant(e, variant, *value)
        {
            return Some(operand);
        }
        self.operand_of_expr(e)
    }

    fn member(&mut self, pos: Pos, base: &Expr, member: &Ident) -> Option<Val> {
        let base = self.expr(base)?;
        // A value that already failed was reported where it failed.
        if matches!(base, Val::Op(Operand::Ref(r)) if r == Ref::INVALID) {
            return None;
        }
        match base {
            Val::Multi { any, outputs, .. }
                if outputs.len() == 1 && !outputs.contains(&member.text) =>
            {
                self.swizzle(pos, Operand::Ref(any), member)
            }
            Val::Items { node, items } => match items.iter().find(|(n, _)| *n == member.text) {
                Some((_, output)) => Some(Val::Op(Operand::Ref(*output))),
                None => {
                    let names: Vec<String> = items.iter().map(|(n, _)| n.clone()).collect();
                    let hint = names::hint(&member.text, &names, "outputs");
                    self.fail(
                        member.pos,
                        Code::UnknownSocket,
                        format!("{} has no output \"{}\"", names::snake(&node), member.text),
                        hint,
                    );
                    None
                }
            },
            Val::Multi { node, any, outputs } => {
                if outputs.contains(&member.text) {
                    Some(Val::Op(Operand::Ref(self.g.output_of(any, &member.text))))
                } else {
                    let hint = names::hint(&member.text, &outputs, "outputs");
                    self.fail(
                        member.pos,
                        Code::UnknownSocket,
                        format!("{node} has no output \"{}\"", member.text),
                        hint,
                    );
                    None
                }
            }
            Val::Op(value) => self.swizzle(pos, value, member),
        }
    }

    /// `.x` or `.xyz` of a vector: a Separate Vector's output, or a Declare of several.
    fn swizzle(&mut self, pos: Pos, value: Operand, member: &Ident) -> Option<Val> {
        // Colour names (`.rgb`) are accepted for the components they name, with a note.
        let colour = !member.text.is_empty() && member.text.chars().all(|c| "rgba".contains(c));
        let text: String = if colour {
            member
                .text
                .chars()
                .map(|c| match c {
                    'r' => 'x',
                    'g' => 'y',
                    'b' => 'z',
                    _ => 'w',
                })
                .collect()
        } else {
            member.text.clone()
        };
        let indices: Option<Vec<usize>> = text.chars().map(|c| "xyzw".find(c)).collect();
        let indices = match indices {
            Some(indices) if (1..=4).contains(&indices.len()) => indices,
            _ => {
                self.error(
                    member.pos,
                    Code::UnknownSocket,
                    format!(
                        "`.{}` isn't a swizzle; use x, y, z and w, such as .xyz",
                        member.text
                    ),
                );
                return None;
            }
        };
        if colour {
            let span = Span {
                start: member.pos,
                end: Pos {
                    line: member.pos.line,
                    column: member.pos.column + member.text.chars().count() as u32,
                },
            };
            self.notes.push(Note::with_edit(
                member.pos,
                format!(
                    ".{} is .{text}; the editor names a vector's components x, y, z and w",
                    member.text
                ),
                TextEdit::replacing(span, text.clone()),
            ));
        }
        self.check_components(value, &member.text, &indices, pos)?;
        if let Operand::Value(literal) | Operand::Stated(literal, _) = value {
            let parts: Vec<f64> = indices.iter().map(|i| literal.component(*i)).collect();
            let folded = match parts.as_slice() {
                [one] => InputValue::from(*one),
                many => InputValue::vector(many),
            };
            return Some(Val::Op(match value {
                Operand::Stated(_, ty) => {
                    Operand::Stated(folded, ty.map(|ty| resized(ty, parts.len())))
                }
                _ => Operand::Value(folded),
            }));
        }
        let separate = self.separate_of(value, pos)?;
        let parts: Vec<Operand> = indices
            .iter()
            .map(|i| Operand::Ref(self.g.output_of(separate, COMPONENTS[*i])))
            .collect();
        match parts.as_slice() {
            [one] => Some(Val::Op(*one)),
            _ => {
                let ty = match parts.len() {
                    2 => shader_graph::types::WgslType::Vec2f,
                    3 => shader_graph::types::WgslType::Vec3f,
                    _ => shader_graph::types::WgslType::Vec4f,
                };
                let mut spec = NodeSpec::new("declare");
                spec.positional = parts;
                spec.types.push(("declare".to_owned(), ty));
                self.add_node(pos, spec)
            }
        }
    }
}
