//! Switches: `match` on an enum input or on a value's width, and `[a, b][i]`.
//! Each arm's value is lowered once, in the order the arms give, and an arm
//! with several patterns feeds the same value to each of them.

use group_builder::{Operand, Ref};
use shader_graph::types::WgslType;

use super::literal::{Lit, fold};
use super::{Lowerer, Val, names};
use crate::ast::{Arg, Arm, Expr, ExprKind, Pattern, Pos, Type};
use crate::error::Code;

/// The width of the cases of a `match width(v)`: one to four components.
const WIDTHS: std::ops::RangeInclusive<i64> = 1..=4;

impl Lowerer<'_> {
    /// `match scrutinee [as T] { arms }`: a Match on an enum input, or a Width
    /// Switch on `width(v)`.
    pub(super) fn match_expr(
        &mut self,
        e: &Expr,
        scrutinee: &Expr,
        ty: Option<&Type>,
        arms: &[Arm],
        label: Option<String>,
    ) -> Option<Val> {
        let as_ty = match ty {
            Some(ty) => Some(self.concrete_type(ty)?),
            None => None,
        };
        if let ExprKind::Call { callee, args, .. } = &scrutinee.kind
            && callee.text == "width"
        {
            return self.width_match(e.pos, args, as_ty, arms, label);
        }
        let ExprKind::Name(name) = &scrutinee.kind else {
            self.error(
                scrutinee.pos,
                Code::Type,
                "match takes an enum input or width(v), such as match mode { … } or match width(v) { … }",
            );
            return None;
        };
        let Some(variants) = self.lookup(name).and_then(|b| b.variants.clone()) else {
            if self.lookup(name).is_none() {
                self.name(name, scrutinee.pos);
            } else {
                self.error(
                    scrutinee.pos,
                    Code::Type,
                    format!("match takes an enum input or width(v), and \"{name}\" is neither"),
                );
            }
            return None;
        };
        let choices: Vec<String> = variants.variants.iter().map(|(n, _)| n.clone()).collect();
        let mut cases: Vec<(i64, Operand)> = Vec::new();
        let mut wildcard: Option<(Pos, Operand)> = None;
        let mut failed = false;
        for arm in arms {
            let operand = self.operand_of_expr(&arm.value);
            failed |= operand.is_none();
            for pattern in &arm.patterns {
                match pattern {
                    Pattern::Wildcard(pos) => match (wildcard, operand) {
                        (Some(_), _) => {
                            self.error(*pos, Code::Reassign, "`_` is given twice in this match");
                            failed = true;
                        }
                        (None, Some(op)) => wildcard = Some((*pos, op)),
                        (None, None) => {}
                    },
                    Pattern::Value(p) => {
                        let ExprKind::Name(variant) = &p.kind else {
                            self.error(
                                p.pos,
                                Code::Syntax,
                                "a pattern is a variant of the enum, by name, or `_`",
                            );
                            failed = true;
                            continue;
                        };
                        let Some((_, value)) = variants.variants.iter().find(|(n, _)| n == variant)
                        else {
                            let hint = names::hint(variant, &choices, "variants");
                            self.fail(
                                p.pos,
                                Code::UnknownOption,
                                format!("\"{variant}\" isn't a variant of {name}"),
                                hint,
                            );
                            failed = true;
                            continue;
                        };
                        if cases.iter().any(|(v, _)| v == value) {
                            self.error(
                                p.pos,
                                Code::Reassign,
                                format!("{variant} is matched by an earlier arm"),
                            );
                            failed = true;
                        } else if let Some(op) = operand {
                            cases.push((*value, op));
                        }
                    }
                }
            }
        }
        if let Some((pos, op)) = wildcard {
            let before = cases.len();
            for (_, value) in &variants.variants {
                if !cases.iter().any(|(v, _)| v == value) {
                    cases.push((*value, op));
                }
            }
            if cases.len() == before {
                self.error(
                    pos,
                    Code::Reassign,
                    "every variant is matched already, so `_` has none left",
                );
                failed = true;
            }
        }
        if failed {
            return None;
        }
        // Cases are linked in variant order, however the arms were written.
        cases.sort_by_key(|(value, _)| *value);
        let partial = cases.len() < variants.variants.len();
        let handle = variants.handle.clone();
        let node = self.record(e.pos, move |g| {
            let mut switch = g.match_on(&handle);
            for (value, op) in cases {
                switch = switch.case(value, op);
            }
            if partial {
                switch = switch.partial();
            }
            if let Some(ty) = as_ty {
                switch = switch.typed(ty);
            }
            let node = switch.add();
            match &label {
                Some(label) => g.label(node, label).first(),
                None => node.first(),
            }
        });
        Some(Val::Op(Operand::Ref(node)))
    }

    /// `match width(v) [as T] { 1 => …, 2 | 3 | 4 => … }`: each width's case is the
    /// arm that names it, and `_` gives the widths no arm names.
    fn width_match(
        &mut self,
        pos: Pos,
        args: &[Arg],
        as_ty: Option<WgslType>,
        arms: &[Arm],
        label: Option<String>,
    ) -> Option<Val> {
        let [Arg { name: None, value }] = args else {
            self.error(pos, Code::Syntax, "width takes one vector: width(v)");
            return None;
        };
        let vector = self.operand_of_expr(value);
        let mut failed = vector.is_none();
        let mut cases: [Option<Operand>; 4] = [None; 4];
        let mut wildcard: Option<(Pos, Operand)> = None;
        for arm in arms {
            let operand = self.operand_of_expr(&arm.value);
            failed |= operand.is_none();
            for pattern in &arm.patterns {
                match pattern {
                    Pattern::Wildcard(p) => match (wildcard, operand) {
                        (Some(_), _) => {
                            self.error(*p, Code::Reassign, "`_` is given twice in this match");
                            failed = true;
                        }
                        (None, Some(op)) => wildcard = Some((*p, op)),
                        (None, None) => {}
                    },
                    Pattern::Value(p) => {
                        let width = match fold(p) {
                            Some(Lit::Int(n)) if WIDTHS.contains(&n) => n as usize,
                            _ => {
                                self.error(p.pos, Code::Type, "a width is 1, 2, 3 or 4 components");
                                failed = true;
                                continue;
                            }
                        };
                        let slot = &mut cases[width - 1];
                        if slot.is_some() {
                            self.error(
                                p.pos,
                                Code::Reassign,
                                format!("{width} components are matched by an earlier arm"),
                            );
                            failed = true;
                        } else {
                            *slot = operand;
                        }
                    }
                }
            }
        }
        if let Some((_, op)) = wildcard {
            for slot in cases.iter_mut().filter(|s| s.is_none()) {
                *slot = Some(op);
            }
        }
        let missing: Vec<String> = cases
            .iter()
            .enumerate()
            .filter(|(_, s)| s.is_none())
            .map(|(i, _)| (i + 1).to_string())
            .collect();
        if !missing.is_empty() && !failed {
            self.error(
                pos,
                Code::Type,
                format!(
                    "match width(…) has no case for {} components; give each a case, or `_` for the rest",
                    missing.join(", ")
                ),
            );
            failed = true;
        }
        if failed {
            return None;
        }
        let (Some(value), operands) = (
            vector,
            cases.map(|c| c.unwrap_or(Operand::Ref(Ref::INVALID))),
        ) else {
            return None;
        };
        let node = self.record(pos, move |g| {
            let node = match as_ty {
                Some(ty) => g.width_switch_as(ty, value, operands),
                None => g.width_switch(value, operands),
            };
            match &label {
                Some(label) => g.label(node, label).first(),
                None => node.first(),
            }
        });
        Some(Val::Op(Operand::Ref(node)))
    }

    /// `[a, b, c][i]`: an Index Switch whose cases are all one type, which is the
    /// type of the first case that has one. A bare number takes that type; a
    /// bare number with no other case to match is an f32.
    pub(super) fn index_switch(
        &mut self,
        pos: Pos,
        cases: &[Expr],
        index: &Expr,
        label: Option<String>,
    ) -> Option<Val> {
        if cases.is_empty() {
            self.error(
                pos,
                Code::Syntax,
                "a list needs at least one case: write `[a, b][i]`",
            );
            return None;
        }
        // Each case as an operand, and its type when the case states one. A bare number's type is
        // the list's, so it's lowered once that's known.
        let mut found: Vec<(Option<Operand>, Option<WgslType>, Pos)> = Vec::new();
        for case in cases {
            if fold(case).is_some() && constructed_type(case).is_none() {
                found.push((None, None, case.pos));
                continue;
            }
            let operand = self.operand_of_expr(case)?;
            let ty = match (constructed_type(case), operand) {
                (Some(ty), _) => Some(ty),
                (None, Operand::Ref(socket)) => match self.g.type_of(socket) {
                    Some(ty) => Some(ty),
                    None => {
                        self.error(
                            case.pos,
                            Code::Type,
                            "the type of this case isn't known here (a type variable decides it); give the value a fixed type first",
                        );
                        return None;
                    }
                },
                (None, Operand::Value(_)) => None,
            };
            found.push((Some(operand), ty, case.pos));
        }
        let ty = majority_type(found.iter().filter_map(|(_, ty, _)| *ty)).unwrap_or(WgslType::F32);
        if let Some((n, (_, other, at))) = found
            .iter()
            .enumerate()
            .find(|(_, (_, t, _))| t.is_some_and(|t| t != ty))
        {
            self.error(
                *at,
                Code::Type,
                format!(
                    "case {} is {}, and the other cases are {ty}: the cases of a list have different types, and every case is one type",
                    n + 1,
                    other.unwrap_or(ty)
                ),
            );
            return None;
        }
        let mut operands = Vec::with_capacity(found.len());
        for (case, (operand, _, _)) in cases.iter().zip(found) {
            match operand {
                Some(operand) => operands.push(operand),
                None => {
                    let fitted = self.operand_as(case, Some(ty))?;
                    operands.push(fitted);
                }
            }
        }
        let index_op = self.index_operand(index)?;
        let node = self.record(pos, move |g| {
            let mut switch = g.index_switch(index_op, ty);
            for (i, operand) in operands.into_iter().enumerate() {
                switch = switch.case(i as i64, operand);
            }
            let node = switch.add();
            match &label {
                Some(label) => g.label(node, label).first(),
                None => node.first(),
            }
        });
        Some(Val::Op(Operand::Ref(node)))
    }

    /// The index of an index switch: an i32 or u32.
    fn index_operand(&mut self, index: &Expr) -> Option<Operand> {
        if fold(index).is_some() {
            return self.operand_as(index, Some(WgslType::I32));
        }
        let operand = self.operand_of_expr(index)?;
        if let Operand::Ref(socket) = operand {
            match self.g.type_of(socket) {
                Some(WgslType::I32 | WgslType::U32) => {}
                Some(ty) => {
                    self.error(
                        index.pos,
                        Code::Type,
                        format!("an index is an i32 or u32, and this is {ty}"),
                    );
                    return None;
                }
                None => {
                    self.error(
                        index.pos,
                        Code::Type,
                        "the type of this index isn't known here; give the value a fixed type first",
                    );
                    return None;
                }
            }
        }
        Some(operand)
    }
}

/// The type most of a list's stated case types are, the first of them on a tie,
/// so one odd case is the one named.
fn majority_type(types: impl Iterator<Item = WgslType>) -> Option<WgslType> {
    let mut counts: Vec<(WgslType, usize)> = Vec::new();
    for ty in types {
        match counts.iter_mut().find(|(t, _)| *t == ty) {
            Some((_, n)) => *n += 1,
            None => counts.push((ty, 1)),
        }
    }
    counts
        .iter()
        .fold(
            None,
            |best: Option<(WgslType, usize)>, &(ty, n)| match best {
                Some((_, best_n)) if best_n >= n => best,
                _ => Some((ty, n)),
            },
        )
        .map(|(ty, _)| ty)
}

/// The type a constructor of literals names, when the case states one: `vec4f(…)` or `i32(1)`.
fn constructed_type(e: &Expr) -> Option<WgslType> {
    super::literal::constructor_literal(e).map(|(ty, _)| ty)
}
