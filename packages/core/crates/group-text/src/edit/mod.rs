//! Edits: the text of statements applied to a document (or a group, by its path)
//! as one batch. The text is lowered against the document, then compiled into the
//! model's existing commands. A node the text describes is matched to a node the
//! document has, by its type, settings and the links into it, so unchanged parts
//! keep their ids and only the values that differ are set.

mod plan;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};
use shader_graph::graph::group_text::GroupMeta;
use shader_graph::graph::group_text::{group_as_text, project_group_names};
use shader_graph::graph::{BatchOp, Command, CommandError, GraphDocument, GraphModel, GroupEntry};
use shader_graph::library;

use crate::ast::{Item, Pos};
use crate::error::{Code, Error, Note};
use crate::lower::existing::Existing;
use crate::lower::{Callee, VariantReads, lower_edit, project_callees};
use crate::parse;

/// What an edit does, as commands for the model and a report of the change.
#[derive(Debug)]
pub struct Edit {
    /// The commands, in order, for `batch`. Refs name the nodes they add.
    pub commands: Vec<Value>,
    pub report: Report,
    pub notes: Vec<Note>,
}

/// The change, by what the text calls each node: its name, else its handle.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    /// Links an edit removes because the socket they used is gone.
    pub dropped: Vec<String>,
    /// Groups the text replaces, by the name it calls them.
    pub groups: Vec<String>,
    /// Groups the text creates, by the name it calls them.
    pub created: Vec<String>,
}

impl Report {
    /// `{ added, changed, removed, dropped, groups, created }`, each a list of names.
    pub fn to_json(&self) -> Value {
        json!({
            "added": self.added,
            "changed": self.changed,
            "removed": self.removed,
            "dropped": self.dropped,
            "groups": self.groups,
            "created": self.created,
        })
    }

    /// The report as the agent reads it, one line per kind of change.
    pub fn summary(&self) -> String {
        let mut lines = Vec::new();
        let list = |kind: &str, items: &[String]| {
            (!items.is_empty()).then(|| format!("{kind}: {}", items.join(", ")))
        };
        lines.extend(list("added", &self.added));
        lines.extend(list("changed", &self.changed));
        lines.extend(list("removed", &self.removed));
        lines.extend(list("groups replaced", &self.groups));
        lines.extend(list("groups created", &self.created));
        lines.extend(list("dropped links", &self.dropped));
        if lines.is_empty() {
            "no change".to_owned()
        } else {
            lines.join("\n")
        }
    }
}

/// The definitions the groups of a text are rebuilt into, one per group, kept while the
/// project's content stays the same: checking a text again rebuilds nothing new.
#[derive(Default)]
pub struct Rebuilds {
    held: RefCell<(u64, HashMap<String, Arc<GraphDocument>>)>,
}

/// Compiles `text` against the document at `path` (group node ids from the root;
/// empty for the root). Every error in the text is reported at once.
pub fn compile(text: &str, model: &GraphModel, path: &[String]) -> Result<Edit, Vec<Error>> {
    compile_reading(text, model, path, &mut Vec::new(), None)
}

/// `compile`, keeping the rebuilt groups in `rebuilds` for the next compile of the same project.
pub fn compile_with(
    text: &str,
    model: &GraphModel,
    path: &[String],
    rebuilds: &Rebuilds,
) -> Result<Edit, Vec<Error>> {
    compile_reading(text, model, path, &mut Vec::new(), Some(rebuilds))
}

/// `compile`, also saying where a bound name was read as a variant.
pub(crate) fn compile_reading(
    text: &str,
    model: &GraphModel,
    path: &[String],
    reads: &mut VariantReads,
    rebuilds: Option<&Rebuilds>,
) -> Result<Edit, Vec<Error>> {
    let file = parse(text)?;
    if model.valid_path(path) != path {
        return Err(vec![Error::new(
            Pos { line: 1, column: 1 },
            Code::UnknownName,
            "no group at this path; read the group ids with graph_read",
        )]);
    }
    let project = model.project();
    let key = model.definition_ref_at(path);
    let mut definitions: Vec<(String, Arc<GraphDocument>)> = project
        .definitions
        .iter_shared()
        .map(|(k, d)| (k.clone(), Arc::clone(d)))
        .collect();
    let mut names = project_group_names(project);
    let mut known: Vec<(String, Callee)> = project_callees(&definitions, &names);

    let mut errors = Vec::new();
    let mut notes = file.notes.clone();
    let mut commands = Vec::new();
    let mut report = Report::default();
    let mut statements = Vec::new();
    for item in file.items {
        match item {
            Item::Stmt(stmt) => statements.push(stmt),
            Item::Group(group) => {
                match group_block(&group, &known, &definitions, model.assets(), reads) {
                    Ok((entry, group_notes)) => {
                        notes.extend(group_notes);
                        match library_block(&group, &entry.definition, model, &names) {
                            Some(Ok(())) => {}
                            Some(Err(error)) => errors.push(error),
                            None if report.created.contains(&group.id) => errors.push(Error::new(
                                group.pos,
                                Code::Unsupported,
                                format!(
                                    "\"{}\" is defined twice in this text; keep one block",
                                    group.id
                                ),
                            )),
                            None if names.values().any(|name| *name == group.id) => {
                                // Rebuilt groups are kept only while no group of this text has been
                                // created: the project the rebuild sees is then the one in the memo.
                                let memo = rebuilds.filter(|_| report.created.is_empty());
                                match replace_group(
                                    &group.id,
                                    group.pos,
                                    Arc::unwrap_or_clone(entry.definition),
                                    &known,
                                    &definitions,
                                    model,
                                    &names,
                                    memo,
                                ) {
                                    Ok(Some((command, dropped))) => {
                                        commands.push(command);
                                        report.groups.push(group.id.clone());
                                        report.dropped.extend(dropped);
                                    }
                                    Ok(None) => {}
                                    Err(error) => errors.push(error),
                                }
                            }
                            None => {
                                match create_group(&group.id, group.pos, entry, &definitions, model)
                                {
                                    Ok((command, definition)) => {
                                        commands.push(command);
                                        report.created.push(group.id.clone());
                                        names.insert(group.id.clone(), group.id.clone());
                                        definitions.push((group.id.clone(), Arc::new(definition)));
                                        known = project_callees(&definitions, &names);
                                    }
                                    Err(error) => errors.push(error),
                                }
                            }
                        }
                    }
                    Err(found) => errors.extend(found),
                }
            }
        }
    }

    if !statements.is_empty() {
        let Some(doc) = project.document(&key) else {
            return Err(vec![Error::new(
                Pos { line: 1, column: 1 },
                Code::UnknownName,
                "the group at this path doesn't exist; read the path with graph_read",
            )]);
        };
        let mut existing = Existing::new(model, doc, path.to_vec());
        existing.group_id = "edit".to_owned();
        match lower_edit(statements, existing, &known, &definitions, reads) {
            Ok((graph, doc_notes)) => {
                notes.extend(doc_notes);
                match plan::plan(model, doc, path, graph) {
                    Ok(planned) => {
                        commands.extend(planned.commands);
                        report.added.extend(planned.report.added);
                        report.changed.extend(planned.report.changed);
                        report.removed.extend(planned.report.removed);
                        report.dropped.extend(planned.report.dropped);
                    }
                    Err(found) => errors.extend(found),
                }
            }
            Err(found) => errors.extend(found),
        }
    }

    if !errors.is_empty() {
        errors.sort_by_key(|e| (e.line, e.column));
        return Err(errors);
    }
    notes.sort_by_key(|n| (n.line, n.column));
    Ok(Edit {
        commands,
        report,
        notes,
    })
}

/// What `check` found: the errors of a text that doesn't compile, else its notes.
#[derive(Debug, Default)]
pub struct Check {
    pub errors: Vec<Error>,
    pub notes: Vec<Note>,
}

impl Check {
    /// `{ errors, notes }`, each diagnostic as `Error::to_json` writes it.
    pub fn to_json(&self) -> Value {
        json!({
            "errors": self.errors.iter().map(Error::to_json).collect::<Vec<_>>(),
            "notes": self.notes.iter().map(Note::to_json).collect::<Vec<_>>(),
        })
    }
}

/// Compiles `text` at `path` without applying it.
pub fn check(text: &str, model: &GraphModel, path: &[String]) -> Check {
    match compile(text, model, path) {
        Ok(edit) => Check {
            errors: Vec::new(),
            notes: edit.notes,
        },
        Err(errors) => Check {
            errors,
            notes: Vec::new(),
        },
    }
}

/// An edit applied to the model: the batch's answer and patch as `GraphModel::apply`
/// returns them, the report and the notes.
pub struct Applied {
    pub applied: shader_graph::graph::Applied,
    pub report: Report,
    pub notes: Vec<Note>,
}

impl Applied {
    /// `{ result, patch, report, notes }`.
    pub fn to_json(&self) -> Result<Value, serde_json::Error> {
        let mut out = self.applied.to_json()?;
        out["report"] = self.report.to_json();
        out["notes"] = Value::Array(self.notes.iter().map(Note::to_json).collect());
        Ok(out)
    }
}

#[derive(Debug)]
pub enum ApplyError {
    /// The text doesn't compile; nothing was applied.
    Text(Vec<Error>),
    /// A command the compiled text produced was refused; the model is unchanged.
    Command(CommandError),
}

/// Compiles `text` at `path` and applies it as one undo step, all or nothing. The
/// model moves back to the path it was at, as the editor's view of it does.
pub fn apply(text: &str, model: &mut GraphModel, path: &[String]) -> Result<Applied, ApplyError> {
    let edit = compile(text, model, path).map_err(ApplyError::Text)?;
    let previous = model.path().to_vec();
    let mut commands = edit.commands;
    if previous != path {
        commands.push(json!({ "kind": "jumpToPath", "args": { "path": previous } }));
    }
    let ops: Vec<BatchOp> = serde_json::from_value(Value::Array(commands))
        .map_err(|e| ApplyError::Command(CommandError::Invalid(e.to_string())))?;
    let applied = model
        .apply(&Command::Batch { ops, dry_run: None })
        .map_err(ApplyError::Command)?;
    Ok(Applied {
        applied,
        report: edit.report,
        notes: edit.notes,
    })
}

/// A `group` block lowered as a group. Its notes come back with it.
fn group_block(
    group: &crate::ast::Group,
    known: &[(String, Callee)],
    definitions: &[(String, Arc<GraphDocument>)],
    assets: &[shader_graph::assets::Asset],
    reads: &mut VariantReads,
) -> Result<(GroupEntry, Vec<Note>), Vec<Error>> {
    crate::lower::lower_block(group, known, definitions, assets, reads)
}

/// The group text a definition is written as under the block `id`: two definitions
/// with the same text are the same group, whatever their ids and positions.
fn printed_group(
    id: &str,
    doc: &GraphDocument,
    model: &GraphModel,
    names: &HashMap<String, String>,
) -> Result<String, String> {
    let label = doc.label.clone().unwrap_or_else(|| id.to_owned());
    let meta = GroupMeta {
        id,
        label: &label,
        category: "custom",
        aliases: &[],
        section: &[],
        search_section: None,
    };
    let lookup = |r: &str| {
        shader_graph::library::entry_for_ref(r)
            .map(|e| e.definition().as_ref())
            .or_else(|| model.project().document(r))
    };
    group_as_text(&meta, doc, &lookup, names.clone(), model.assets())
}

/// A definition as its own printed text builds it. Text fixes what a definition
/// leaves open, such as the order its nodes are made in, which decides what the
/// printer writes inline; a block is compared with the existing group after both
/// have been through the same build. The definition itself when it doesn't print.
fn rebuilt(
    id: &str,
    existing: &GraphDocument,
    known: &[(String, Callee)],
    definitions: &[(String, Arc<GraphDocument>)],
    model: &GraphModel,
    names: &HashMap<String, String>,
) -> Arc<GraphDocument> {
    let built = printed_group(id, existing, model, names)
        .ok()
        .and_then(|text| crate::parser::parse(&text).ok())
        .and_then(|file| {
            file.items.into_iter().find_map(|item| match item {
                Item::Group(group) if group.id == id => Some(group),
                _ => None,
            })
        })
        .and_then(|group| {
            group_block(&group, known, definitions, model.assets(), &mut Vec::new()).ok()
        });
    built.map_or_else(|| Arc::new(existing.clone()), |(entry, _)| entry.definition)
}

/// `rebuilt`, kept in `memo` by the group's key while the project's content revision holds.
#[allow(clippy::too_many_arguments)]
fn rebuilt_cached(
    id: &str,
    key: &str,
    existing: &GraphDocument,
    known: &[(String, Callee)],
    definitions: &[(String, Arc<GraphDocument>)],
    model: &GraphModel,
    names: &HashMap<String, String>,
    memo: Option<&Rebuilds>,
) -> Arc<GraphDocument> {
    let Some(memo) = memo else {
        return rebuilt(id, existing, known, definitions, model, names);
    };
    let revision = model.project().content_revision();
    let mut held = memo.held.borrow_mut();
    if held.0 != revision {
        *held = (revision, HashMap::new());
    }
    if let Some(doc) = held.1.get(key) {
        return Arc::clone(doc);
    }
    let doc = rebuilt(id, existing, known, definitions, model, names);
    held.1.insert(key.to_owned(), Arc::clone(&doc));
    doc
}

/// A block for a library group. Its text has to be the library's, so it changes
/// nothing; `None` when the block names a project group instead.
fn library_block(
    group: &crate::ast::Group,
    definition: &GraphDocument,
    model: &GraphModel,
    names: &HashMap<String, String>,
) -> Option<Result<(), Error>> {
    let entry = library::entries().iter().find(|e| e.id == group.id)?;
    let same = match (
        printed_group(&group.id, definition, model, names),
        printed_group(&group.id, entry.definition(), model, names),
    ) {
        (Ok(block), Ok(library)) => block == library,
        _ => false,
    };
    Some(if same {
        Ok(())
    } else {
        Err(Error::new(
            group.pos,
            Code::Unsupported,
            format!(
                "\"{}\" is a library group, and its text can only be left as the library's; copy it into the project to change it",
                group.id
            ),
        ))
    })
}

/// The command that adds a group the project doesn't have, keyed by its text name
/// (the project naming rule gives a key that is a text name its own name), and the
/// definition it adds. A user group, so it's editable like one made in the editor.
fn create_group(
    id: &str,
    pos: Pos,
    entry: GroupEntry,
    definitions: &[(String, Arc<GraphDocument>)],
    model: &GraphModel,
) -> Result<(Value, GraphDocument), Error> {
    if model.project().definitions.contains_key(id) || definitions.iter().any(|(k, _)| k == id) {
        return Err(Error::new(
            pos,
            Code::UnknownName,
            format!("a group keyed \"{id}\" already exists in this project; pick another name"),
        ));
    }
    let mut definition = Arc::unwrap_or_clone(entry.definition);
    definition.locked = false;
    definition.category = (!entry.category.is_empty()).then_some(entry.category);
    let command = json!({
        "kind": "addDefinition",
        "args": {
            "definitionRef": id,
            "definition": serde_json::to_value(&definition)
                .map_err(|e| Error::new(pos, Code::Type, e.to_string()))?,
        }
    });
    Ok((command, definition))
}

/// The command that replaces a project group's definition, and the links its
/// instances lose. `None` when the block writes the group as it is now.
#[allow(clippy::too_many_arguments)]
fn replace_group(
    id: &str,
    pos: Pos,
    definition: GraphDocument,
    known: &[(String, Callee)],
    definitions: &[(String, Arc<GraphDocument>)],
    model: &GraphModel,
    names: &HashMap<String, String>,
    memo: Option<&Rebuilds>,
) -> Result<Option<(Value, Vec<String>)>, Error> {
    let key = names
        .iter()
        .find(|(_, name)| name.as_str() == id)
        .map(|(key, _)| key.as_str());
    let Some(key) = key else {
        return Err(Error::new(
            pos,
            Code::UnknownName,
            format!("no group \"{id}\" in this project to replace"),
        ));
    };
    let existing = model.project().document(key).ok_or_else(|| {
        Error::new(
            pos,
            Code::UnknownName,
            format!("no group \"{id}\" in this project to replace"),
        )
    })?;
    let unchanged = match (
        printed_group(
            id,
            &rebuilt_cached(id, key, existing, known, definitions, model, names, memo),
            model,
            names,
        ),
        printed_group(id, &definition, model, names),
    ) {
        (Ok(before), Ok(after)) => before == after,
        _ => false,
    };
    if unchanged {
        return Ok(None);
    }
    let id = key;
    let mut dropped = Vec::new();
    let inputs: Vec<&str> = definition.inputs.iter().map(|h| h.id.as_str()).collect();
    let outputs: Vec<&str> = definition.outputs.iter().map(|h| h.id.as_str()).collect();
    for (_, doc) in definitions {
        if !doc.group_refs().any(|reference| reference == id) {
            continue;
        }
        let handles = shader_graph::graph::group_text::node_handles(doc).unwrap_or_default();
        let name = |node: &str| {
            let node = doc.node(node);
            node.and_then(|n| n.data.name.clone())
                .or_else(|| handles.get(node.map_or("", |n| n.id.as_str())).cloned())
                .unwrap_or_default()
        };
        for node in doc
            .nodes()
            .iter()
            .filter(|n| n.definition_ref() == Some(id))
        {
            for edge in doc.edges_into(&node.id) {
                if !inputs.contains(&edge.target_handle.as_str()) {
                    dropped.push(format!(
                        "{} input {} from {}",
                        name(&node.id),
                        edge.target_handle,
                        name(&edge.source)
                    ));
                }
            }
            for edge in doc.edges_from(&node.id) {
                if !outputs.contains(&edge.source_handle.as_str()) {
                    dropped.push(format!(
                        "{} output {} to {}",
                        name(&node.id),
                        edge.source_handle,
                        name(&edge.target)
                    ));
                }
            }
        }
    }
    let command = serde_json::json!({
        "kind": "replaceDefinition",
        "args": {
            "definitionRef": id,
            "definition": serde_json::to_value(&definition).map_err(|e| Error::new(pos, Code::Type, e.to_string()))?,
        }
    });
    Ok(Some((command, dropped)))
}
