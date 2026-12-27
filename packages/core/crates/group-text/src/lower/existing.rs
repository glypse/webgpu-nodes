//! Edit mode: the document an edit changes, as the lowering reads it. Its nodes
//! are names and handles the text can read. Each output of an existing node is
//! read through a group input the builder links from, so the lowering stays the
//! group lowering's and the compiler matches what it made against the nodes.
//! The statements that act on existing nodes (`delete`, `rename`, `name.socket =`)
//! and the `let`s that name them are recorded here for the compiler.

use std::collections::HashMap;

use group_builder::{Input, Operand, Ref, handle_id};
use shader_graph::graph::group_text::handle_key;
use shader_graph::graph::{GROUP_INPUT, GraphDocument, GraphModel};
use shader_graph::types::{
    HandleType, InputControl, InputValue, ScalarKind, ScalarValue, WgslType,
    is_connection_compatible,
};

use super::literal::{Lit, element, fit};
use super::{Lowerer, Val, names};
use crate::ast::{Expr, Ident, Pos, Stmt, StmtKind, Target};
use crate::error::Code;

/// The document an edit changes.
pub(crate) struct Existing<'a> {
    pub model: &'a GraphModel,
    pub doc: &'a GraphDocument,
    /// The group node ids from the root to the document; empty for the root.
    pub path: Vec<String>,
    /// The printer's handle of each node, by node id.
    pub handles: HashMap<String, String>,
    /// The group id the builder names its handles with.
    pub group_id: String,
    /// The group input each existing output a binding reads is linked through,
    /// by the input's handle id.
    pub sources: HashMap<String, ExistingOutput>,
    /// The outputs of each existing node a binding reads, by node id.
    pub bound: HashMap<String, Vec<(String, Ref)>>,
    pub lets: Vec<Let>,
    pub deletes: Vec<Delete>,
    pub renames: Vec<Rename>,
    pub sets: Vec<SocketSet>,
}

/// One output of an existing node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExistingOutput {
    pub node: String,
    pub handle: String,
}

/// A `let` that binds a node: its name, the node it made (or the existing node it replaces).
#[derive(Clone)]
pub(crate) struct Let {
    pub name: String,
    pub pos: Pos,
    /// The existing node the name names, which the `let` replaces.
    pub target: Option<String>,
    /// The socket the value is, when the value is a node's output.
    pub value: Option<Operand>,
}

#[derive(Clone)]
pub(crate) struct Delete {
    pub target: String,
}

#[derive(Clone)]
pub(crate) struct Rename {
    pub target: String,
    pub name: String,
}

/// `name.socket = value` on an existing node.
#[derive(Clone)]
pub(crate) struct SocketSet {
    pub target: String,
    pub socket: String,
    pub value: Operand,
}

impl<'a> Existing<'a> {
    pub(crate) fn new(model: &'a GraphModel, doc: &'a GraphDocument, path: Vec<String>) -> Self {
        let handles = shader_graph::graph::group_text::node_handles(doc).unwrap_or_default();
        Self {
            model,
            doc,
            path,
            handles,
            group_id: String::new(),
            sources: HashMap::new(),
            bound: HashMap::new(),
            lets: Vec::new(),
            deletes: Vec::new(),
            renames: Vec::new(),
            sets: Vec::new(),
        }
    }

    /// The existing node a name or handle names.
    pub(crate) fn find(&self, text: &str) -> Option<String> {
        if let Some(node) = self
            .doc
            .nodes()
            .iter()
            .find(|n| n.data.name.as_deref() == Some(text))
        {
            return Some(node.id.clone());
        }
        self.handles
            .iter()
            .find(|(_, handle)| handle.as_str() == text)
            .map(|(id, _)| id.clone())
    }

    /// What the text calls a node, for messages: its name, else its handle.
    pub(crate) fn describe(&self, id: &str) -> String {
        match self.doc.node(id) {
            Some(node) => node
                .data
                .name
                .clone()
                .or_else(|| self.handles.get(id).cloned())
                .unwrap_or_else(|| names::snake(&node.node_type)),
            None => id.to_owned(),
        }
    }

    /// A group input of the document, which a binding reads from its Group Input node.
    fn group_input(&self, text: &str) -> Option<ExistingOutput> {
        let input = self
            .doc
            .inputs
            .iter()
            .find(|h| shader_graph::graph::group_text::handle_key(h) == text)?;
        let node = self
            .doc
            .nodes()
            .iter()
            .find(|n| n.node_type == GROUP_INPUT)?;
        Some(ExistingOutput {
            node: node.id.clone(),
            handle: input.id.clone(),
        })
    }
}

impl Lowerer<'_> {
    /// `reads_number` for a name the edited document binds.
    pub(super) fn existing_is_number(&self, name: &str) -> bool {
        let Some(existing) = self.edit.as_ref() else {
            return false;
        };
        let takes = |ty: WgslType| is_connection_compatible(ty, WgslType::U32);
        let Some(node) = existing.find(name).and_then(|id| existing.doc.node(&id)) else {
            return existing.doc.inputs.iter().any(|input| {
                handle_key(input) == name
                    && !matches!(input.ty, HandleType::Fixed(ty) if !takes(ty))
            });
        };
        let descriptor = existing.model.resolve_descriptor(node);
        matches!(descriptor.outputs.as_slice(), [output]
            if takes(existing.model.resolve_output_handle_type_at(&node.id, &output.id, &existing.path)))
    }

    /// The value an existing node's outputs make, for a name the text doesn't bind.
    pub(super) fn existing_value(&mut self, name: &str) -> Option<Val> {
        let model = self.edit.as_ref()?.model;
        let node_id = {
            let existing = self.edit.as_ref()?;
            existing.find(name)
        };
        let Some(node_id) = node_id else {
            return self.existing_group_input(name);
        };
        if let Some(items) = self.edit.as_ref()?.bound.get(&node_id).cloned() {
            return Some(self.items_of(&node_id, items));
        }
        let node = self.edit.as_ref()?.doc.node(&node_id)?.clone();
        let descriptor = model.resolve_descriptor(&node);
        let outputs: Vec<String> = descriptor.outputs.iter().map(|o| o.id.clone()).collect();
        let path = self.edit.as_ref()?.path.clone();
        let mut items = Vec::new();
        for output in outputs {
            let ty = model.resolve_output_handle_type_at(&node_id, &output, &path);
            let key = format!("{node_id}/{output}");
            let socket = self.g.input(&key, Input::from(ty));
            let existing = self.edit.as_mut()?;
            let group = existing.group_id.clone();
            existing.sources.insert(
                handle_id(&group, true, &key),
                ExistingOutput {
                    node: node_id.clone(),
                    handle: output.clone(),
                },
            );
            items.push((output, socket));
        }
        self.edit
            .as_mut()?
            .bound
            .insert(node_id.clone(), items.clone());
        Some(self.items_of(&node_id, items))
    }

    fn items_of(&self, node_id: &str, items: Vec<(String, Ref)>) -> Val {
        let label = self
            .edit
            .as_ref()
            .map_or_else(|| node_id.to_owned(), |e| e.describe(node_id));
        Val::Items { node: label, items }
    }

    fn existing_group_input(&mut self, name: &str) -> Option<Val> {
        let existing = self.edit.as_ref()?;
        let source = existing.group_input(name)?;
        let ty = existing
            .doc
            .inputs
            .iter()
            .find(|h| h.id == source.handle)
            .and_then(|h| match &h.ty {
                shader_graph::types::HandleType::Fixed(ty) => Some(*ty),
                _ => None,
            })
            .unwrap_or(WgslType::F32);
        let key = format!("{}/{}", source.node, source.handle);
        let socket = self.g.input(&key, Input::from(ty));
        let existing = self.edit.as_mut()?;
        let group = existing.group_id.clone();
        existing
            .sources
            .insert(handle_id(&group, true, &key), source);
        Some(Val::Op(Operand::Ref(socket)))
    }

    /// Edit statements. Returns whether `stmt` was one of them.
    pub(super) fn edit_statement(&mut self, stmt: &Stmt) -> bool {
        match &stmt.kind {
            StmtKind::Let { name, value } => {
                self.edit_let(name, value, &stmt.attrs);
                true
            }
            StmtKind::Delete(name) => {
                self.edit_delete(name);
                true
            }
            StmtKind::Rename { from, to } => {
                self.edit_rename(from, to);
                true
            }
            StmtKind::Assign {
                target:
                    Target {
                        name,
                        socket: Some(socket),
                        ..
                    },
                value,
                ..
            } => {
                self.edit_set(name, socket, value);
                true
            }
            StmtKind::Expr(expr) => {
                self.edit_sink(expr, &stmt.attrs);
                true
            }
            StmtKind::Input(_) | StmtKind::Output(_) | StmtKind::TypeDecl { .. } => {
                self.error(
                    stmt.pos,
                    Code::Unsupported,
                    "a group's interface isn't edited here; write the group's `group` block to change it",
                );
                true
            }
            // Frames and zones are lowered as they are in a group; their nodes are matched like any others.
            StmtKind::Frame(_) | StmtKind::Zone(_) | StmtKind::State { .. } => false,
            StmtKind::Assign { .. } => false,
        }
    }

    fn edit_let(&mut self, name: &Ident, value: &Expr, attrs: &[crate::ast::Attr]) {
        let target = self.edit.as_ref().and_then(|e| e.find(&name.text));
        if target.is_none() {
            if name.text.starts_with('_') {
                self.error(
                    name.pos,
                    Code::ReservedName,
                    format!(
                        "\"{}\" is a node's handle, and no node here has it; name the new node with a name without `_`",
                        name.text
                    ),
                );
            } else if let Err(message) =
                shader_graph::graph::group_text::check_node_name(&name.text)
            {
                self.error(name.pos, Code::Syntax, message);
            }
        }
        let before = self.bindings.len();
        self.let_(name, value, attrs);
        let value = self
            .bindings
            .get(before..)
            .and_then(|added| added.iter().rev().find(|b| b.name == name.text))
            .and_then(|b| operand_of_val(&b.val));
        if let Some(existing) = self.edit.as_mut() {
            existing.lets.push(Let {
                name: name.text.clone(),
                pos: name.pos,
                target,
                value,
            });
        }
    }

    fn edit_delete(&mut self, name: &Ident) {
        match self.edit.as_ref().and_then(|e| e.find(&name.text)) {
            Some(target) => {
                if let Some(existing) = self.edit.as_mut() {
                    existing.deletes.push(Delete { target });
                }
            }
            None => self.unknown_node(name),
        }
    }

    fn edit_rename(&mut self, from: &Ident, to: &Ident) {
        let Some(target) = self.edit.as_ref().and_then(|e| e.find(&from.text)) else {
            self.unknown_node(from);
            return;
        };
        if let Err(message) = shader_graph::graph::group_text::check_node_name(&to.text) {
            self.error(to.pos, Code::Syntax, message);
            return;
        }
        if let Some(existing) = self.edit.as_mut() {
            existing.renames.push(Rename {
                target,
                name: to.text.clone(),
            });
        }
    }

    fn edit_set(&mut self, name: &Ident, socket: &Ident, value: &Expr) {
        let Some(target) = self.edit.as_ref().and_then(|e| e.find(&name.text)) else {
            self.unknown_node(name);
            return;
        };
        let Some(existing) = self.edit.as_ref() else {
            return;
        };
        let node = existing.doc.node(&target).cloned();
        let Some(node) = node else { return };
        let descriptor = existing.model.resolve_descriptor(&node);
        let Some(input) = descriptor.inputs.iter().find(|i| i.id == socket.text) else {
            let choices: Vec<String> = descriptor.inputs.iter().map(|i| i.id.clone()).collect();
            let hint = names::hint(&socket.text, &choices, "inputs");
            self.fail(
                socket.pos,
                Code::UnknownSocket,
                format!(
                    "{} has no input \"{}\"",
                    existing.describe(&target),
                    socket.text
                ),
                hint,
            );
            return;
        };
        let ty = match input.types.as_slice() {
            [ty] => Some(*ty),
            _ => None,
        };
        // Where the socket takes several types, a value written with one that isn't
        // the socket's now is a constant, which brings its type.
        let current = existing
            .model
            .types_of(&target, None)
            .and_then(|types| types.input_type(&socket.text));
        let enumerated = matches!(input.control, Some(InputControl::Enum { .. }));
        let operand = if enumerated {
            self.socket_operand(&descriptor, &socket.text, value)
        } else {
            self.operand_as(value, ty)
        };
        let Some(mut operand) = operand else {
            return;
        };
        // An input that falls back holds no value of its own: a literal is a Declare linked to it.
        if input.fallback
            && let Operand::Value(literal) | Operand::Stated(literal, _) = operand
        {
            let stated = match operand {
                Operand::Stated(_, stated) => stated,
                _ => None,
            };
            let made = ty.or(current).or(stated).unwrap_or(WgslType::F32);
            if let Some(stated) = stated
                && let Err(message) = stored_as(literal, stated, made)
            {
                self.error(value.pos, Code::Type, message);
                return;
            }
            let node = self.record(value.pos, |g| g.constant(made, literal).first());
            operand = Operand::Ref(node);
        }
        if let Operand::Stated(literal, Some(stated)) = operand {
            if let Some(ty) = ty {
                if let Err(message) = stored_as(literal, stated, ty) {
                    self.error(value.pos, Code::Type, message);
                    return;
                }
            } else if current
                .is_some_and(|t| t.kind() != stated.kind() || t.components() < stated.components())
            {
                let node = self.record(value.pos, |g| g.constant(stated, literal).first());
                operand = Operand::Ref(node);
            }
        }
        if let Some(existing) = self.edit.as_mut() {
            existing.sets.push(SocketSet {
                target,
                socket: socket.text.clone(),
                value: operand,
            });
        }
    }

    /// A call statement: a sink, such as `frag_output(color = x)`, or a group with no output.
    fn edit_sink(&mut self, expr: &Expr, attrs: &[crate::ast::Attr]) {
        let looks = self.let_attrs(attrs, "");
        if looks.wireless || looks.hide_links_at.is_some() {
            self.error(
                expr.pos,
                Code::Type,
                "a sink is no reroute: @wireless and @hide_links are for a `let`",
            );
        }
        let crate::ast::ExprKind::Call { callee, args, .. } = &expr.kind else {
            self.error(
                expr.pos,
                Code::Unsupported,
                "a bare expression isn't a statement; bind it with `let`, or call a sink such as `frag_output(color = x)`",
            );
            return;
        };
        match self.group_named(&callee.text) {
            Some(group) if group.resolved.outputs.is_empty() => {
                self.group_sink(
                    expr.pos,
                    &callee.text,
                    group,
                    args,
                    looks.label.as_deref(),
                    looks.shown,
                );
            }
            _ => {
                self.sink_shown = looks.shown;
                let _ = self.expr_labelled(expr, looks.label.as_deref());
                self.sink_shown = group_builder::Shown::default();
            }
        }
    }

    fn unknown_node(&mut self, name: &Ident) {
        let choices: Vec<String> = self
            .edit
            .as_ref()
            .map(|e| {
                let mut all: Vec<String> = e
                    .doc
                    .nodes()
                    .iter()
                    .filter_map(|n| n.data.name.clone())
                    .collect();
                all.extend(e.handles.values().cloned());
                all
            })
            .unwrap_or_default();
        let hint = names::hint(&name.text, &choices, "nodes");
        self.fail(
            name.pos,
            Code::UnknownName,
            format!("no node \"{}\" in this document", name.text),
            hint,
        );
    }
}

/// Refuses a typed value that a socket of type `ty` would change.
fn stored_as(value: InputValue, stated: WgslType, ty: WgslType) -> Result<(), String> {
    if stated.components() > ty.components() {
        return Err(format!("a {stated} doesn't fit in {ty}"));
    }
    for i in 0..stated.components() {
        let lit = match value {
            InputValue::Vector(v) => v.component(i),
            InputValue::Scalar(s) => Some(s),
        };
        let lit = match lit {
            Some(ScalarValue::Bool(b)) => Lit::Bool(b),
            Some(ScalarValue::Num(n)) if stated.kind() != ScalarKind::F32 => Lit::Int(n as i64),
            Some(ScalarValue::Num(n)) => Lit::Num(n),
            None => continue,
        };
        fit(lit, element(ty))?;
    }
    Ok(())
}

/// The operand a value binding is, for the compiler: a node's output, or a group input's.
fn operand_of_val(val: &Val) -> Option<Operand> {
    match val {
        Val::Op(op) => Some(*op),
        Val::Multi { any, .. } => Some(Operand::Ref(*any)),
        Val::Items { items, .. } => items.first().map(|(_, r)| Operand::Ref(*r)),
    }
}
