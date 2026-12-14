//! Lowering: parsed groups become node groups through `group_builder`, which
//! checks them against the node registry. Names, sockets and settings are
//! looked up here, so errors name the text's spelling and position; what the
//! builder and the core still find is attributed to the expression that made it.

mod attrs;
mod calls;
mod expr;
mod interface;
mod literal;
mod names;
mod nodes;
mod render;
mod statements;
mod switches;
mod zones;

use group_builder::describe::{Menu, check_entry_with, entry_of};
use group_builder::{EnumRef, ErrorKind, GroupBuilder, Operand, Ref, ResolvedGroup, TypeVar};
use shader_graph::graph::query_results::Severity;
use shader_graph::graph::{GraphDocument, GroupEntry};
use shader_graph::library;
use shader_graph::types::{EnumVariant, toggle_variants};

use crate::ast::{Group, Ident, Item, Pos, Type};
use crate::error::{Code, Error, Note};
use crate::parse;

/// A text that builds: its groups, and the notes on the accepted spellings it uses.
#[derive(Debug)]
pub struct Built {
    pub entries: Vec<GroupEntry>,
    pub notes: Vec<Note>,
}

/// Parses `text` and lowers each group in it, in order. A group may call the
/// standard library and the groups before it. Every error is reported at once.
pub fn build(text: &str) -> Result<Built, Vec<Error>> {
    let file = parse(text)?;
    let mut notes = file.notes;
    let mut errors = Vec::new();
    let mut entries = Vec::new();
    let mut known: Vec<(String, Callee)> = Vec::new();
    for item in &file.items {
        match item {
            Item::Group(group) => match lower_group(group, &known, &entries) {
                Ok((entry, callee, group_notes)) => {
                    known.push((group.id.clone(), callee));
                    entries.push(entry);
                    notes.extend(group_notes);
                }
                Err(found) => errors.extend(found),
            },
            Item::Stmt(stmt) => errors.push(Error::new(
                stmt.pos,
                Code::Unsupported,
                "documents and edit statements aren't implemented yet; write groups",
            )),
        }
    }
    if errors.is_empty() {
        notes.sort_by_key(|n| (n.line, n.column));
        Ok(Built { entries, notes })
    } else {
        errors.sort_by_key(|e| (e.line, e.column));
        Err(errors)
    }
}

/// A group a call can name: how the builder calls it, and its enum inputs' variants.
#[derive(Clone)]
pub(super) struct Callee {
    pub resolved: ResolvedGroup,
    pub enums: Vec<(String, Vec<EnumVariant>)>,
}

impl Callee {
    fn of(definition: &GraphDocument, resolved: ResolvedGroup) -> Self {
        let enums = definition
            .inputs
            .iter()
            .filter_map(|h| Some((h.key.clone()?, h.variants.clone()?)))
            .filter(|(_, variants)| *variants != toggle_variants())
            .collect();
        Self { resolved, enums }
    }
}

fn lower_group(
    group: &Group,
    known: &[(String, Callee)],
    deps: &[GroupEntry],
) -> Result<(GroupEntry, Callee, Vec<Note>), Vec<Error>> {
    let mut lowerer = Lowerer::new(group, known, deps);
    for dep in deps {
        lowerer.g.know(&dep.id, dep.definition.clone());
    }
    lowerer.statements(&group.body);
    lowerer.finish()
}

/// A value an expression makes: a socket or literal, or a node's outputs, read by name.
#[derive(Clone, Debug)]
pub(super) enum Val {
    Op(Operand),
    Multi {
        node: String,
        /// Any output of the node, to find the others by name.
        any: Ref,
        outputs: Vec<String>,
    },
    /// A node's outputs, each read by name, with the value each is.
    Items {
        node: String,
        items: Vec<(String, Ref)>,
    },
}

#[derive(Clone)]
pub(super) struct Binding {
    name: String,
    pos: Pos,
    val: Val,
    /// For an enum input or a toggle: its variants by name, to compare with.
    variants: Option<Variants>,
    role: Role,
}

/// What a name is bound to, which decides whether an assignment may rebind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    /// An input, a `let`, or a name a zone's block declares for itself.
    Value,
    /// A state item of the zone with this id, assignable while that zone is open.
    State(usize),
    /// A zone's final value for a state name, bound once the zone's block ends.
    Result,
}

/// An `out` declared without a value, given one later by `name = …` at the top level.
#[derive(Clone)]
pub(super) struct PendingOutput {
    pub name: Ident,
    pub ty: Option<Type>,
    pub label: Option<String>,
    pub assigned: bool,
}

#[derive(Clone)]
pub(super) struct Variants {
    pub handle: EnumRef,
    pub variants: Vec<(String, i64)>,
}

/// One group being lowered: its builder, scope and the errors so far.
pub(super) struct Lowerer<'a> {
    id: String,
    label: String,
    category: String,
    menu: Menu,
    known: &'a [(String, Callee)],
    /// The groups in this text before this one, which it may call.
    deps: &'a [GroupEntry],
    g: GroupBuilder<'static>,
    errors: Vec<Error>,
    pos: Pos,
    bindings: Vec<Binding>,
    /// Where the innermost scope's bindings start: a zone's block is a scope of its own.
    scope: usize,
    /// The zones being lowered, innermost last, by id.
    zones: Vec<usize>,
    zone_ids: usize,
    types: Vec<(String, TypeVar)>,
    /// The Separate Vector of each value that has been swizzled, by value.
    swizzles: Vec<(Operand, Ref)>,
    /// The node or link each expression made, by the id the builder gave it.
    owners: Vec<(String, Pos)>,
    inputs: Vec<String>,
    outputs: Vec<String>,
    pending: Vec<PendingOutput>,
    notes: Vec<Note>,
    widget: Option<attrs::WidgetSpec>,
}

fn no_groups(id: &str) -> Result<ResolvedGroup, ErrorKind> {
    Err(ErrorKind::NoGroup(id.to_owned()))
}

impl<'a> Lowerer<'a> {
    fn new(group: &Group, known: &'a [(String, Callee)], deps: &'a [GroupEntry]) -> Self {
        let mut lowerer = Lowerer {
            id: group.id.clone(),
            label: group.label.clone().unwrap_or_else(|| {
                names::title(&names::snake(group.id.trim_start_matches("std-")))
            }),
            category: String::new(),
            menu: Menu::default(),
            known,
            deps,
            g: GroupBuilder::new(&group.id, &no_groups),
            errors: Vec::new(),
            pos: group.pos,
            bindings: Vec::new(),
            scope: 0,
            zones: Vec::new(),
            zone_ids: 0,
            types: Vec::new(),
            swizzles: Vec::new(),
            owners: Vec::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            pending: Vec::new(),
            notes: Vec::new(),
            widget: None,
        };
        for attr in &group.attrs {
            lowerer.group_attr(attr);
        }
        lowerer
    }

    fn error(&mut self, pos: Pos, code: Code, message: impl Into<String>) {
        self.errors.push(Error::new(pos, code, message));
    }

    fn note(&mut self, pos: Pos, message: impl Into<String>) {
        self.notes.push(Note::new(pos, message));
    }

    /// Runs a builder call that may add nodes and links, and attributes what it
    /// adds, and any mistake it records, to `pos`.
    fn record<T>(&mut self, pos: Pos, make: impl FnOnce(&GroupBuilder<'static>) -> T) -> T {
        let counts = self.g.element_counts();
        let failed = self.g.error_count();
        let made = make(&self.g);
        let (nodes, links) = self.g.element_ids_since(counts);
        self.owners
            .extend(nodes.into_iter().chain(links).map(|id| (id, pos)));
        for message in self.g.errors_since(failed) {
            self.error(pos, Code::Type, message);
        }
        made
    }

    fn lookup(&self, name: &str) -> Option<&Binding> {
        self.bindings.iter().rev().find(|b| b.name == name)
    }

    fn finish(mut self) -> Result<(GroupEntry, Callee, Vec<Note>), Vec<Error>> {
        let widget = self.widget_plan();
        let Lowerer {
            id,
            label,
            category,
            menu,
            g,
            mut errors,
            pos,
            inputs,
            outputs,
            owners,
            deps,
            pending,
            notes,
            ..
        } = self;
        for output in pending.iter().filter(|p| !p.assigned) {
            errors.push(Error::new(
                output.name.pos,
                Code::Syntax,
                format!(
                    "\"{}\" is declared without a value and never given one; write `out {}{} = …`",
                    output.name.text,
                    output.name.text,
                    output
                        .ty
                        .as_ref()
                        .map_or(String::new(), |t| format!(": {t}"))
                ),
            ));
        }
        let input_refs: Vec<&str> = inputs.iter().map(String::as_str).collect();
        let output_refs: Vec<&str> = outputs.iter().map(String::as_str).collect();
        let finished = match g.finish(&input_refs, &output_refs) {
            Ok(finished) => finished,
            Err(kinds) => {
                errors.extend(
                    kinds
                        .iter()
                        .map(|kind| Error::new(pos, Code::Type, kind.to_string())),
                );
                return Err(errors);
            }
        };
        let widget = widget.map(|plan| plan.resolve(&finished.input_keys));
        let mut resolved = ResolvedGroup {
            reference: String::new(),
            inputs: finished.input_keys.clone(),
            outputs: finished.output_keys.clone(),
        };
        let entry = match entry_of(&id, &label, &category, &menu, widget, finished) {
            Ok(entry) => entry,
            Err(message) => {
                errors.push(Error::new(pos, Code::Type, message));
                return Err(errors);
            }
        };
        match check_entry_with(&entry, deps) {
            Ok(found) => {
                for diagnostic in found.iter().filter(|d| d.severity == Severity::Error) {
                    let at = diagnostic
                        .node_id
                        .as_deref()
                        .or(diagnostic.edge_id.as_deref())
                        .and_then(|id| owners.iter().find(|(o, _)| o == id))
                        .map_or(pos, |(_, at)| *at);
                    errors.push(Error::new(at, Code::Type, diagnostic.message.clone()));
                }
            }
            Err(message) => errors.push(Error::new(pos, Code::Type, message)),
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        resolved.reference = entry.id.clone();
        let callee = Callee::of(&entry.definition, resolved);
        Ok((entry, callee, notes))
    }
}

pub(super) fn library_group(name: &str) -> Option<Callee> {
    let id = format!("std-{}", names::kebab(name));
    let entry = library::entries().iter().find(|e| e.id == id)?;
    let keys = |handles: &[shader_graph::types::GroupHandleDef]| -> Vec<(String, String)> {
        handles
            .iter()
            .filter_map(|h| Some((h.key.clone()?, h.id.clone())))
            .collect()
    };
    let resolved = ResolvedGroup {
        reference: entry.reference.clone(),
        inputs: keys(&entry.definition.inputs),
        outputs: keys(&entry.definition.outputs),
    };
    Some(Callee::of(&entry.definition, resolved))
}
