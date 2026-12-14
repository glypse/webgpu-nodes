//! Statements of a group's body: its interface, `let`s and frames.

use group_builder::{Frame, Operand, Ref};

use super::literal::{constructed, constructor_literal};
use super::{Lowerer, Val, names};
use crate::ast::{Attr, Expr, Ident, Stmt, StmtKind};
use crate::error::Code;

impl Lowerer<'_> {
    pub(super) fn statements(&mut self, body: &[Stmt]) {
        for stmt in body {
            self.statement(stmt);
        }
    }

    fn statement(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::TypeDecl { name, ty } => self.type_decl(name, ty),
            StmtKind::Input(input) => self.input(input, &stmt.attrs),
            StmtKind::Output(output) => {
                self.output(&output.name, output.ty.as_ref(), output.label.as_ref(), &output.value);
            }
            StmtKind::Let { name, value } => {
                let width = self.width_of(value);
                let bound = self.bindings.len();
                self.let_(name, value, &stmt.attrs);
                if let Some(binding) = self.bindings.get_mut(bound) {
                    binding.width = width;
                }
            }
            StmtKind::Frame(frame) => self.frame(stmt, frame),
            StmtKind::Assign { target, .. } => self.error(
                stmt.pos,
                Code::Reassign,
                format!(
                    "\"{}\" can't be reassigned here; only zone state can be reassigned",
                    target.name.text
                ),
            ),
            StmtKind::Zone(_) => self.error(
                stmt.pos,
                Code::Unsupported,
                "zones (repeat, passes, simulate, compute) aren't implemented yet",
            ),
            StmtKind::State { .. } => self.error(
                stmt.pos,
                Code::Unsupported,
                "state is part of a zone, and zones aren't implemented yet",
            ),
            StmtKind::Expr(_) => self.error(
                stmt.pos,
                Code::Unsupported,
                "a bare expression isn't a statement in a group, and sinks aren't implemented yet; bind it with `let`, or give it as an `out`",
            ),
            StmtKind::Delete(_) | StmtKind::Rename { .. } => self.error(
                stmt.pos,
                Code::Unsupported,
                "delete and rename are edit statements, which aren't implemented yet",
            ),
        }
    }

    /// `let name = value`: a binding. A constructor of literals bound this way is a
    /// Constant node; a `@label` names the node, and `@wireless` makes a reroute.
    fn let_(&mut self, name: &Ident, value: &Expr, attrs: &[Attr]) {
        let (label, wireless) = self.let_attrs(attrs, &name.text);
        if let Some((ty, lits)) = constructor_literal(value)
            && !wireless
        {
            match constructed(ty, &lits) {
                Ok(literal) => {
                    let label = label.clone();
                    let node = self.record(value.pos, |g| {
                        let node = g.constant(ty, literal);
                        match &label {
                            Some(label) => g.label(node, label).first(),
                            None => node.first(),
                        }
                    });
                    self.bind(&name.text, name.pos, Val::Op(Operand::Ref(node)), None);
                }
                Err(message) => self.error(value.pos, Code::Type, message),
            }
            return;
        }
        // A wireless reroute takes the label itself; the value it passes on is unlabelled.
        let value_label = if wireless { None } else { label.as_deref() };
        // A failed value still binds its name, so later uses don't report it as unbound.
        let Some(val) = self.expr_labelled(value, value_label) else {
            self.bind(
                &name.text,
                name.pos,
                Val::Op(Operand::Ref(Ref::INVALID)),
                None,
            );
            return;
        };
        if wireless {
            let Some(source) = self.operand(val, value.pos) else {
                return;
            };
            let label = label.unwrap_or_else(|| names::title(&name.text));
            let reroute = self.record(value.pos, |g| g.wireless(&label, source).first());
            self.bind(&name.text, name.pos, Val::Op(Operand::Ref(reroute)), None);
            return;
        }
        self.bind(&name.text, name.pos, val, None);
    }

    fn frame(&mut self, stmt: &Stmt, frame: &crate::ast::Frame) {
        let tint = self.frame_tint(&stmt.attrs);
        let mut layout = Frame::new(frame.title.clone().unwrap_or_default());
        if let Some(text) = &frame.text {
            layout = layout.note(text.clone());
        }
        if let Some(tint) = tint {
            layout = layout.tint(tint);
        }
        self.record(stmt.pos, |g| g.begin_frame(layout));
        self.statements(&frame.body);
        self.g.end_frame();
    }
}
