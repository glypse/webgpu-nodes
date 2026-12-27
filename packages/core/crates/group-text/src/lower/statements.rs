//! Statements of a group's body: its interface, `let`s and frames.

use group_builder::{Frame, Operand, Ref, Shown};
use shader_graph::types::WgslType;

use super::attrs::LetAttrs;
use super::literal::{Lit, constructed, constructor_literal, fold};
use super::{Lowerer, PendingOutput, Role, Val, names};
use crate::ast::{AssignOp, Attr, Expr, ExprKind, Ident, Output, Pos, Stmt, StmtKind, Target};
use crate::error::Code;

impl Lowerer<'_> {
    pub(super) fn statements(&mut self, body: &[Stmt]) {
        for stmt in body {
            self.statement(stmt);
        }
    }

    pub(super) fn statement(&mut self, stmt: &Stmt) {
        if self.edit.is_some() && self.edit_statement(stmt) {
            return;
        }
        let in_zone = !self.zones.is_empty();
        match &stmt.kind {
            StmtKind::TypeDecl { .. } | StmtKind::Input(_) | StmtKind::Output(_) if in_zone => {
                self.error(
                    stmt.pos,
                    Code::Unsupported,
                    "interface declarations aren't made inside a zone; a zone's values leave it through its state",
                );
            }
            StmtKind::TypeDecl { name, ty } => self.type_decl(name, ty),
            StmtKind::Input(input) => self.input(input, &stmt.attrs),
            StmtKind::Output(output) => self.output_stmt(output),
            StmtKind::Let { name, value } => self.let_(name, value, &stmt.attrs),
            StmtKind::Frame(frame) => self.frame(stmt, frame),
            StmtKind::Assign { target, op, value } => self.assign(stmt, target, *op, value),
            StmtKind::Zone(zone) => self.zone(stmt, zone),
            StmtKind::State { .. } => self.error(
                stmt.pos,
                Code::Unsupported,
                "state belongs to a zone: write it directly in a repeat, passes or simulate block",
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

    /// An `out`: with its value, or declared now and given one by a later `name = …`.
    fn output_stmt(&mut self, output: &Output) {
        let key = &output.name.text;
        let declared =
            self.outputs.contains(key) || self.pending.iter().any(|p| p.name.text == *key);
        if declared {
            self.error(
                output.name.pos,
                Code::Reassign,
                format!("output \"{key}\" is declared twice"),
            );
            return;
        }
        match &output.value {
            Some(value) => {
                self.output(
                    &output.name,
                    output.ty.as_ref(),
                    output.label.as_ref(),
                    value,
                );
            }
            None => self.pending.push(PendingOutput {
                name: output.name.clone(),
                ty: output.ty.clone(),
                label: output.label.clone(),
                assigned: false,
            }),
        }
    }

    /// The value of an output declared without one. The canonical form puts it on
    /// the declaring line, so the assignment is accepted with a note.
    fn assign_output(&mut self, stmt: &Stmt, index: usize, op: AssignOp, value: &Expr) {
        let pending = self.pending[index].clone();
        let name = &pending.name.text;
        if pending.assigned {
            self.error(
                stmt.pos,
                Code::Reassign,
                format!("\"{name}\" is already given its value; an output takes one value"),
            );
            return;
        }
        if op != AssignOp::Set {
            self.error(
                stmt.pos,
                Code::Reassign,
                format!(
                    "\"{name}\" is given its value with `{name} = …`, not a compound assignment"
                ),
            );
            return;
        }
        self.pending[index].assigned = true;
        let ty = pending
            .ty
            .as_ref()
            .map_or(String::new(), |t| format!(": {t}"));
        let label = pending
            .label
            .as_ref()
            .map_or(String::new(), |l| format!(" {l:?}"));
        self.note(
            stmt.pos,
            format!(
                "\"{name}\" is given its value after its declaration; write `out {name}{ty}{label} = …` on the declaring line"
            ),
        );
        self.output(
            &pending.name,
            pending.ty.as_ref(),
            pending.label.as_ref(),
            value,
        );
    }

    /// `name = value`, `name += value` and the other compound assignments: they
    /// rebind a zone's state from this line on. Nothing else can be reassigned.
    fn assign(&mut self, stmt: &Stmt, target: &Target, op: AssignOp, value: &Expr) {
        if let Some(socket) = &target.socket {
            self.error(
                socket.pos,
                Code::Unsupported,
                format!(
                    "setting {}.{} is an edit statement, which isn't implemented yet",
                    target.name.text, socket.text
                ),
            );
            return;
        }
        let name = &target.name.text;
        if target.index.is_none()
            && self.zones.is_empty()
            && let Some(index) = self.pending.iter().position(|p| p.name.text == *name)
        {
            self.assign_output(stmt, index, op, value);
            return;
        }
        // The zone's own state binding, which a result of a nested zone may shadow by name.
        let open = self.zones.last().copied();
        let state = self.bindings.iter().rposition(|b| {
            b.name == *name && matches!(b.role, Role::State(zone) if Some(zone) == open)
        });
        let Some(index) = state.or_else(|| self.bindings.iter().rposition(|b| b.name == *name))
        else {
            if self.pending.iter().any(|p| p.name.text == *name) {
                self.error(
                    target.name.pos,
                    Code::Reassign,
                    format!(
                        "\"{name}\" is an output, given its value at the group's top level; it can't be assigned in a zone"
                    ),
                );
                return;
            }
            let choices: Vec<String> = self.bindings.iter().map(|b| b.name.clone()).collect();
            let hint = names::hint(name, &choices, "names");
            self.fail(
                target.name.pos,
                Code::UnknownName,
                format!("no name \"{name}\" in scope"),
                hint,
            );
            return;
        };
        let binding = self.bindings[index].clone();
        if let Role::Element(zone) = binding.role
            && self.zones.last() == Some(&zone)
        {
            self.assign_element(target, op, value, index);
            return;
        }
        if let Role::Texel(zone) = binding.role
            && self.zones.last() == Some(&zone)
            && (target.index.is_some() || self.written_at(index))
        {
            self.assign_element(target, op, value, index);
            return;
        }
        if target.index.is_some() {
            self.error(
                target.name.pos,
                Code::Unsupported,
                format!("only a compute zone's items are written at an index, not \"{name}\""),
            );
            return;
        }
        match binding.role {
            Role::State(zone) | Role::Texel(zone) if self.zones.last() == Some(&zone) => {
                if matches!(binding.role, Role::Texel(_))
                    && !binding.assigned
                    && op != AssignOp::Set
                {
                    self.error(
                        target.name.pos,
                        Code::UnknownName,
                        format!("\"{name}\" is read before its value is given"),
                    );
                    return;
                }
                let val = match op {
                    AssignOp::Set => self.expr(value),
                    AssignOp::Compound(bin) => match self.operand(binding.val, target.name.pos) {
                        Some(current) => self.compound(stmt.pos, bin, current, value),
                        None => None,
                    },
                };
                self.bindings[index].val = val.unwrap_or(Val::Op(Operand::Ref(Ref::INVALID)));
                self.bindings[index].assigned = true;
                // From here on the name means the state again, not a nested zone's result it hid.
                let mut later = index + 1;
                while later < self.bindings.len() {
                    if self.bindings[later].name == *name {
                        self.bindings.remove(later);
                    } else {
                        later += 1;
                    }
                }
            }
            Role::State(_) | Role::Texel(_) | Role::Element(_) => self.error(
                target.name.pos,
                Code::Reassign,
                format!("\"{name}\" is state of an outer zone; assign it in that zone's block"),
            ),
            Role::Result => self.error(
                target.name.pos,
                Code::Reassign,
                format!(
                    "\"{name}\" is a zone's result; a zone's state is assigned inside its block"
                ),
            ),
            Role::Value => self.error(
                stmt.pos,
                Code::Reassign,
                format!("\"{name}\" can't be reassigned here; only zone state can be reassigned"),
            ),
        }
    }

    /// Whether the item bound at `binding` has been written at an index or position.
    fn written_at(&self, binding: usize) -> bool {
        self.element_indices.iter().any(|(b, _)| *b == binding)
    }

    /// `name[at] = value`: a buffer item's element, or a texture item's texel at a position.
    fn assign_element(&mut self, target: &Target, op: AssignOp, value: &Expr, binding: usize) {
        let name = &target.name.text;
        let buffer = matches!(self.bindings[binding].role, Role::Element(_));
        let at = match &target.index {
            Some(at) if buffer || !self.bindings[binding].assigned => at,
            None if buffer => {
                self.error(
                    target.name.pos,
                    Code::Syntax,
                    format!("\"{name}\" is a buffer: write one element, as `{name}[i] = …`"),
                );
                return;
            }
            _ => {
                self.error(
                    target.name.pos,
                    Code::Reassign,
                    format!(
                        "\"{name}\" is written at a position, so that's its only assignment: `{name}[p] = …`"
                    ),
                );
                return;
            }
        };
        if op != AssignOp::Set {
            self.error(
                target.name.pos,
                Code::Unsupported,
                if buffer {
                    format!("write an element with `=`: the item's @mode says how \"{name}\" combines writes")
                } else {
                    format!("write \"{name}\" at a position with `=`")
                },
            );
            return;
        }
        if self.bindings[binding].assigned {
            self.error(
                target.name.pos,
                Code::Reassign,
                format!("\"{name}\" is written once: each invocation writes one element"),
            );
            return;
        }
        let ty = if buffer {
            WgslType::U32
        } else {
            WgslType::Vec2i
        };
        let element = self.operand_as(at, Some(ty));
        let val = self.expr(value);
        self.element_indices
            .push((binding, element.unwrap_or(Operand::Ref(Ref::INVALID))));
        self.bindings[binding].val = val.unwrap_or(Val::Op(Operand::Ref(Ref::INVALID)));
        self.bindings[binding].assigned = true;
    }

    /// `let name = value`: a binding. A constructor of literals bound this way is a
    /// Constant node; a `@label` names the node, and `@wireless` makes a reroute.
    pub(super) fn let_(&mut self, name: &Ident, value: &Expr, attrs: &[Attr]) {
        let LetAttrs {
            label,
            wireless,
            shown,
            hide_links_at,
        } = self.let_attrs(attrs, &name.text);
        if let Some(at) = hide_links_at
            && !wireless
        {
            self.error(
                at,
                Code::Type,
                "@hide_links is for a wireless reroute: `@wireless @hide_links(false) let name = …`",
            );
        }
        let made_from = self.g.element_counts().0;
        // An integer with a suffix is a constant of its type, as a constructor is.
        let typed = constructor_literal(value).or_else(|| match fold(value)? {
            lit @ Lit::Sized(ty, _) => Some((ty, vec![lit])),
            _ => None,
        });
        if let Some((ty, lits)) = typed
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
                    self.show_made(value.pos, Some(node), shown, made_from);
                    self.bind(&name.text, name.pos, Val::Op(Operand::Ref(node)), None);
                }
                Err(message) => self.error(value.pos, Code::Type, message),
            }
            return;
        }
        // Another name for an enum is that enum: its variants are read beside it.
        let variants = match &value.kind {
            ExprKind::Name(other) => self.lookup(other).and_then(|b| b.variants.clone()),
            _ => None,
        };
        // A wireless reroute takes the label itself; the value it passes on is unlabelled.
        // A swizzle makes a Separate Vector, which is named once it's made.
        let swizzle = matches!(strip_parens(value).kind, ExprKind::Member { .. });
        let value_label = if wireless || swizzle {
            None
        } else {
            label.as_deref()
        };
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
        // A binding with no node would lose the type a literal states.
        let val = match val {
            Val::Op(Operand::Stated(literal, Some(ty))) if ty != WgslType::Bool => {
                let node = self.record(value.pos, |g| g.constant(ty, literal).first());
                Val::Op(Operand::Ref(node))
            }
            val => val,
        };
        if !wireless {
            if let (true, Some(label)) = (swizzle, &label)
                && !val_ref(&val).is_some_and(|node| self.g.label_made(node, label, made_from))
            {
                self.error(
                    value.pos,
                    Code::Type,
                    "a label names a node, and this is a socket",
                );
            }
            self.show_made(value.pos, val_ref(&val), shown, made_from);
        }
        if wireless {
            let Some(source) = self.operand(val, value.pos) else {
                return;
            };
            let label = label.unwrap_or_else(|| names::title(&name.text));
            let reroute = self.record(value.pos, |g| g.wireless(&label, source).first());
            self.show_made(value.pos, Some(reroute), shown, made_from);
            self.bind(&name.text, name.pos, Val::Op(Operand::Ref(reroute)), None);
            return;
        }
        self.bind(&name.text, name.pos, val, variants);
    }

    /// States how the editor draws the node a statement made, when its attributes say.
    pub(super) fn show_made(
        &mut self,
        pos: Pos,
        node: Option<Ref>,
        shown: Shown,
        made_from: usize,
    ) {
        if !shown.is_stated() {
            return;
        }
        if !node.is_some_and(|node| self.g.show(node, shown, made_from)) {
            self.error(
                pos,
                Code::Type,
                "@hide_unlinked_sockets and @hide_links name a node, and this makes none: it is a name, a literal or a socket",
            );
        }
    }

    fn frame(&mut self, stmt: &Stmt, frame: &crate::ast::Frame) {
        let (tint, hide_unlinked, attr_note) = self.frame_attrs(&stmt.attrs);
        let mut layout = match &frame.title {
            Some(title) => Frame::new(title.clone()),
            None => Frame::unlabelled(),
        };
        if let Some(text) = &frame.text {
            layout = layout.note(text.clone());
        }
        if let Some((at, note)) = attr_note {
            if frame.title.is_some() {
                self.error(
                    at,
                    Code::Syntax,
                    "a frame with a title states its note after it: `frame \"Title\" \"note\" { … }`; @note is for a frame with no title",
                );
            } else {
                layout = layout.note(note);
            }
        }
        if let Some(tint) = tint {
            layout = layout.tint(tint);
        }
        if let Some(hide) = hide_unlinked {
            layout = layout.hide_unlinked(hide);
        }
        self.record(stmt.pos, |g| g.begin_frame(layout));
        self.statements(&frame.body);
        self.g.end_frame();
    }
}

/// An output of the node a value is: the node's, when the value is one.
pub(super) fn val_ref(val: &Val) -> Option<Ref> {
    match val {
        Val::Op(Operand::Ref(node)) => Some(*node),
        Val::Multi { any, .. } => Some(*any),
        Val::Items { items, .. } => items.first().map(|(_, node)| *node),
        Val::Op(_) => None,
    }
}

fn strip_parens(mut expr: &Expr) -> &Expr {
    while let ExprKind::Paren(inner) = &expr.kind {
        expr = inner;
    }
    expr
}
