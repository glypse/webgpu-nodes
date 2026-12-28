//! Lowering: parsed groups become node groups through `group_builder`, which
//! checks them against the node registry. Names, sockets and settings are
//! looked up here, so errors name the text's spelling and position; what the
//! builder and the core still find is attributed to the expression that made it.

mod attrs;
mod calls;
pub(crate) mod existing;
mod expr;
mod held;
mod interface;
mod literal;
pub(crate) mod names;
mod nodes;
mod render;
mod statements;
mod switches;
mod zones;

use group_builder::{
    EnumRef, ErrorKind, GroupBuilder, Operand, Output, Ref, ResolvedGroup, TypeVar,
};
use group_builder::{Menu, check_entry_with, entry_of};
use shader_graph::assets::Asset;
use shader_graph::graph::group_text::handle_key;
use shader_graph::graph::query_results::Severity;
use shader_graph::graph::{GraphDocument, GroupEntry, ROOT_ID};
use shader_graph::library;
use shader_graph::types::{EnumVariant, toggle_variants};
use std::sync::Arc;

pub(crate) use held::is_list_item;

use crate::ast::{File, Group, Ident, Item, Pos, Type};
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
    build_after(text, &[])
}

/// As `build`, where the groups may also call `earlier`: the groups of files
/// built before this one, as the entries they built.
pub fn build_after(text: &str, earlier: &[GroupEntry]) -> Result<Built, Vec<Error>> {
    let file = parse(text)?;
    let (entries, notes, errors) = lower_file(&file, earlier, |_| false, &mut Vec::new());
    if errors.is_empty() {
        Ok(Built { entries, notes })
    } else {
        Err(errors)
    }
}

/// Where a text reads a name that's also bound as a variant: each position and name.
pub(crate) type VariantReads = Vec<(Pos, String)>;

/// Lowers the groups of a parsed file in order, leaving out those `skip` names.
/// Returns the entries built, the notes on the accepted spellings, and the errors,
/// each sorted by position. Top-level statements are refused: a file holds groups.
pub(crate) fn lower_file(
    file: &File,
    earlier: &[GroupEntry],
    skip: impl Fn(&Group) -> bool,
    reads: &mut VariantReads,
) -> (Vec<GroupEntry>, Vec<Note>, Vec<Error>) {
    let mut notes = file.notes.clone();
    let mut errors = Vec::new();
    let mut entries = Vec::new();
    let mut known: Vec<(String, Callee)> = earlier.iter().map(earlier_callee).collect();
    let mut deps: Vec<GroupEntry> = earlier.to_vec();
    for item in &file.items {
        match item {
            Item::Group(group) if skip(group) => {}
            Item::Group(group) => match lower_group(group, &known, &deps, reads) {
                Ok((entry, callee, group_notes)) => {
                    known.push((group.id.clone(), callee));
                    deps.push(entry.clone());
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
    notes.sort_by_key(|n| (n.line, n.column));
    errors.sort_by_key(|e| (e.line, e.column));
    (entries, notes, errors)
}

/// An earlier file's group, as a call by its bare id (its ref without `@version`).
fn earlier_callee(entry: &GroupEntry) -> (String, Callee) {
    let name = entry.id.split('@').next().unwrap_or(&entry.id).to_owned();
    let resolved = ResolvedGroup {
        reference: entry.id.clone(),
        inputs: entry
            .definition
            .inputs
            .iter()
            .map(|h| (handle_key(h), h.id.clone()))
            .collect(),
        outputs: entry
            .definition
            .outputs
            .iter()
            .map(|h| (handle_key(h), h.id.clone()))
            .collect(),
    };
    (name, Callee::of(&entry.definition, resolved))
}

/// A group a call can name: how the builder calls it, and its enum inputs' variants.
#[derive(Clone)]
pub(crate) struct Callee {
    pub resolved: ResolvedGroup,
    pub enums: Vec<(String, Vec<EnumVariant>)>,
}

impl Callee {
    fn of(definition: &GraphDocument, resolved: ResolvedGroup) -> Self {
        let enums = definition
            .inputs
            .iter()
            .filter_map(|h| Some((handle_key(h), h.variants.clone()?)))
            .filter(|(_, variants)| *variants != toggle_variants())
            .collect();
        Self { resolved, enums }
    }
}

/// A `group` block of an edit, lowered as a group the project's groups can call.
pub(crate) fn lower_block(
    group: &Group,
    known: &[(String, Callee)],
    definitions: &[(String, Arc<GraphDocument>)],
    assets: &[Asset],
    reads: &mut VariantReads,
) -> Result<(GroupEntry, Vec<Note>), Vec<Error>> {
    // The block's diagnostics check it in a project of these definitions, so each
    // group a block calls is one of them.
    let deps: Vec<GroupEntry> = definitions
        .iter()
        .filter(|(id, _)| id != ROOT_ID)
        .map(|(id, doc)| GroupEntry {
            id: id.clone(),
            label: doc.label.clone().unwrap_or_default(),
            aliases: Vec::new(),
            category: String::new(),
            section: Vec::new(),
            search_section: None,
            dependencies: Vec::new(),
            definition: Arc::clone(doc),
            widget: None,
        })
        .collect();
    let mut lowerer = Lowerer::new(group, known, &deps);
    lowerer.assets = assets;
    // The group's current definition isn't the one being built: types read through
    // it would be the old group's.
    for dep in deps.iter().filter(|dep| dep.id != group.id) {
        lowerer.g.know(&dep.id, Arc::clone(&dep.definition));
    }
    lowerer.statements(&group.body);
    reads.append(&mut lowerer.variant_reads);
    lowerer.finish().map(|(entry, _, notes)| (entry, notes))
}

fn lower_group(
    group: &Group,
    known: &[(String, Callee)],
    deps: &[GroupEntry],
    reads: &mut VariantReads,
) -> Result<(GroupEntry, Callee, Vec<Note>), Vec<Error>> {
    let mut lowerer = Lowerer::new(group, known, deps);
    for dep in deps {
        lowerer.g.know(&dep.id, Arc::clone(&dep.definition));
    }
    lowerer.statements(&group.body);
    reads.append(&mut lowerer.variant_reads);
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
    /// Whether an assignment has given a state binding its value; one never assigned is left as it starts.
    assigned: bool,
}

/// What a name is bound to, which decides whether an assignment may rebind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    /// An input, a `let`, or a name a zone's block declares for itself.
    Value,
    /// A state item of the zone with this id, assignable while that zone is open.
    State(usize),
    /// A compute zone's item, written by assignment while that zone is open: it has no value until then.
    Texel(usize),
    /// A compute zone's buffer item, written as `name[index] = …` while that zone is open.
    Element(usize),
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
    /// How the editor draws the sink statement being lowered, from its attributes.
    sink_shown: group_builder::Shown,
    types: Vec<(String, TypeVar)>,
    /// The Separate Vector of each value that has been swizzled, by value.
    swizzles: Vec<(Operand, Ref)>,
    /// The node or link each expression made, by the id the builder gave it.
    owners: Vec<(String, Pos)>,
    inputs: Vec<String>,
    /// Each variant name of an enum input, with the input's name and the variant's position.
    variant_names: Vec<(String, String, Pos)>,
    outputs: Vec<String>,
    pending: Vec<PendingOutput>,
    /// The element each buffer item is written at, by its binding, until its zone closes.
    element_indices: Vec<(usize, Operand)>,
    notes: Vec<Note>,
    /// Where a name that's also bound was read as a variant, and the name.
    variant_reads: Vec<(Pos, String)>,
    widget: Option<attrs::WidgetSpec>,
    /// Set for an edit: the existing document its names read, and what its statements act on.
    edit: Option<Box<existing::Existing<'a>>>,
    /// The project's assets, which an Image, Video or Audio In node names.
    assets: &'a [Asset],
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
            sink_shown: group_builder::Shown::default(),
            types: Vec::new(),
            swizzles: Vec::new(),
            owners: Vec::new(),
            inputs: Vec::new(),
            variant_names: Vec::new(),
            outputs: Vec::new(),
            pending: Vec::new(),
            element_indices: Vec::new(),
            notes: Vec::new(),
            variant_reads: Vec::new(),
            widget: None,
            edit: None,
            assets: &[],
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

    /// An output given no value: declared with its type and left unlinked, with a
    /// note on the spelling that links it.
    fn unlinked_output(&mut self, output: &PendingOutput) {
        let name = output.name.text.clone();
        let Some(ty) = &output.ty else {
            self.error(
                output.name.pos,
                Code::Type,
                format!(
                    "\"{name}\" has no value and no type, so its type can't be inferred; write `out {name}: T`"
                ),
            );
            return;
        };
        let Some(handle) = self.handle_type(ty) else {
            return;
        };
        let mut socket = Output::new(handle);
        if let Some(label) = &output.label {
            socket = socket.label(label.clone());
        }
        self.record(output.name.pos, |g| g.output_unlinked(&name, socket));
        self.outputs.push(name.clone());
        self.note(
            output.name.pos,
            format!(
                "\"{name}\" has no value, so the output is unlinked; give it one with out {name}: {ty} = …"
            ),
        );
    }

    fn lookup(&self, name: &str) -> Option<&Binding> {
        self.bindings.iter().rev().find(|b| b.name == name)
    }

    fn finish(mut self) -> Result<(GroupEntry, Callee, Vec<Note>), Vec<Error>> {
        let widget = self.widget_plan();
        for output in self.pending.clone().iter().filter(|p| !p.assigned) {
            self.unlinked_output(output);
        }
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
            notes,
            assets,
            ..
        } = self;
        let input_refs: Vec<&str> = inputs.iter().map(String::as_str).collect();
        let output_refs: Vec<&str> = outputs.iter().map(String::as_str).collect();
        let finished = match g.finish(&input_refs, &output_refs) {
            Ok(finished) => finished,
            Err(kinds) => {
                // What a statement's nodes were refused for is reported at it already.
                for message in kinds.iter().map(ToString::to_string) {
                    if !errors.iter().any(|e| e.message == message) {
                        errors.push(Error::new(pos, Code::Type, message));
                    }
                }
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
        match check_entry_with(&entry, deps, assets) {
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
        inputs: keys(&entry.definition().inputs),
        outputs: keys(&entry.definition().outputs),
    };
    Some(Callee::of(entry.definition(), resolved))
}

/// Where an edit's value comes from: a node the edit makes, or an existing output.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Link {
    Node { node: String, handle: String },
    Existing(existing::ExistingOutput),
}

/// What an edit's statements describe, as the builder made it and the existing
/// document they act on.
pub(crate) struct EditGraph {
    pub raw: group_builder::Raw,
    /// Each existing output a binding reads, by the handle id its group input has.
    pub sources: std::collections::HashMap<String, existing::ExistingOutput>,
    pub lets: Vec<ResolvedLet>,
    pub deletes: Vec<existing::Delete>,
    pub renames: Vec<existing::Rename>,
    pub sets: Vec<ResolvedSet>,
}

pub(crate) struct ResolvedLet {
    pub name: String,
    pub pos: Pos,
    pub target: Option<String>,
    /// The node the name binds, `None` when the value is a number.
    pub head: Option<Link>,
}

pub(crate) struct ResolvedSet {
    pub target: String,
    pub socket: String,
    pub value: SetValue,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SetValue {
    Link(Link),
    Literal(shader_graph::types::InputValue),
}

/// Lowers an edit's statements against the existing document. The result is
/// the builder's graph, or every error the text has.
pub(crate) fn lower_edit(
    body: Vec<crate::ast::Stmt>,
    mut existing: existing::Existing<'_>,
    known: &[(String, Callee)],
    definitions: &[(String, Arc<GraphDocument>)],
    reads: &mut VariantReads,
) -> Result<(EditGraph, Vec<Note>), Vec<Error>> {
    existing.group_id = "edit".to_owned();
    let group = Group {
        pos: Pos { line: 1, column: 1 },
        note: None,
        attrs: Vec::new(),
        id: "edit".to_owned(),
        id_pos: Pos { line: 1, column: 1 },
        label: None,
        body,
    };
    let mut lowerer = Lowerer::new(&group, known, &[]);
    for (id, doc) in definitions {
        lowerer.g.know(id, Arc::clone(doc));
    }
    lowerer.assets = existing.model.assets();
    lowerer.edit = Some(Box::new(existing));
    lowerer.statements(&group.body);
    reads.append(&mut lowerer.variant_reads);
    lowerer.finish_edit()
}

impl Lowerer<'_> {
    fn finish_edit(mut self) -> Result<(EditGraph, Vec<Note>), Vec<Error>> {
        let Some(existing) = self.edit.take() else {
            return Err(Vec::new());
        };
        let existing::Existing {
            sources,
            lets,
            deletes,
            renames,
            sets,
            ..
        } = *existing;
        let mut errors = std::mem::take(&mut self.errors);
        let link_of = |g: &GroupBuilder<'static>, op: Operand| -> Option<Link> {
            match op {
                Operand::Value(_) | Operand::Stated(..) => None,
                Operand::Ref(r) => match g.source_of(r) {
                    group_builder::Source::Node { node, handle } => {
                        Some(Link::Node { node, handle })
                    }
                    group_builder::Source::Input { handle } => {
                        sources.get(&handle).cloned().map(Link::Existing)
                    }
                    group_builder::Source::Invalid => None,
                },
            }
        };
        let mut resolved_lets = Vec::new();
        for let_ in &lets {
            let head = let_.value.and_then(|op| link_of(&self.g, op));
            if let_.value.is_some()
                && head.is_none()
                && !matches!(let_.value, Some(Operand::Ref(r)) if r == Ref::INVALID)
            {
                errors.push(Error::new(
                    let_.pos,
                    Code::Type,
                    format!(
                        "\"{}\" is a number, so no node is made for it; a let names a node, such as `let {} = f32(…)`",
                        let_.name, let_.name
                    ),
                ));
                continue;
            }
            resolved_lets.push(ResolvedLet {
                name: let_.name.clone(),
                pos: let_.pos,
                target: let_.target.clone(),
                head,
            });
        }
        let mut resolved_sets = Vec::new();
        for set in &sets {
            let value = match set.value {
                Operand::Value(v) | Operand::Stated(v, _) => Some(SetValue::Literal(v)),
                op => link_of(&self.g, op).map(SetValue::Link),
            };
            if let Some(value) = value {
                resolved_sets.push(ResolvedSet {
                    target: set.target.clone(),
                    socket: set.socket.clone(),
                    value,
                });
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let raw = self.g.raw();
        if !raw.errors.is_empty() {
            return Err(raw
                .errors
                .iter()
                .map(|m| Error::new(Pos { line: 1, column: 1 }, Code::Type, m.clone()))
                .collect());
        }
        Ok((
            EditGraph {
                raw,
                sources,
                lets: resolved_lets,
                deletes,
                renames,
                sets: resolved_sets,
            },
            self.notes,
        ))
    }
}

/// The groups of the project a call can name, as the lowering knows them.
pub(crate) fn project_callees(
    definitions: &[(String, Arc<GraphDocument>)],
    names: &std::collections::HashMap<String, String>,
) -> Vec<(String, Callee)> {
    definitions
        .iter()
        .filter_map(|(key, doc)| {
            let name = names.get(key)?;
            let resolved = ResolvedGroup {
                reference: key.clone(),
                inputs: doc
                    .inputs
                    .iter()
                    .map(|h| (handle_key(h), h.id.clone()))
                    .collect(),
                outputs: doc
                    .outputs
                    .iter()
                    .map(|h| (handle_key(h), h.id.clone()))
                    .collect(),
            };
            Some((name.clone(), Callee::of(doc, resolved)))
        })
        .collect()
}
