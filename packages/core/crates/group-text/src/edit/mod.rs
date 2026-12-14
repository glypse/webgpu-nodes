//! Edits: the text of statements applied to a document (or a group, by its path)
//! as one batch. The text is lowered against the document, then compiled into the
//! model's existing commands. A node the text describes is matched to a node the
//! document has, by its type, settings and the links into it, so unchanged parts
//! keep their ids and only the values that differ are set.

mod plan;

use serde_json::Value;
use shader_graph::graph::{GraphDocument, GraphModel, GroupEntry, ROOT_ID};

use crate::ast::{Item, Pos};
use crate::error::{Code, Error, Note};
use crate::lower::existing::Existing;
use crate::lower::{Callee, lower_edit, project_callees};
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
    pub groups: Vec<String>,
}

impl Report {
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
        lines.extend(list("dropped links", &self.dropped));
        if lines.is_empty() {
            "no change".to_owned()
        } else {
            lines.join("\n")
        }
    }
}

/// Compiles `text` against the document at `path` (group node ids from the root;
/// empty for the root). Every error in the text is reported at once.
pub fn compile(text: &str, model: &GraphModel, path: &[String]) -> Result<Edit, Vec<Error>> {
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
    let definitions: Vec<(String, GraphDocument)> = project
        .definitions
        .iter()
        .map(|(k, d)| (k.clone(), d.clone()))
        .collect();
    let known: Vec<(String, Callee)> = project_callees(&definitions);

    let mut errors = Vec::new();
    let mut notes = file.notes.clone();
    let mut commands = Vec::new();
    let mut report = Report::default();
    let mut statements = Vec::new();
    for item in file.items {
        match item {
            Item::Stmt(stmt) => statements.push(stmt),
            Item::Group(group) => match group_block(&group, &known, &definitions) {
                Ok((entry, group_notes)) => {
                    notes.extend(group_notes);
                    match replace_group(&group.id, group.pos, entry.definition, &definitions) {
                        Ok((command, dropped)) => {
                            commands.push(command);
                            report.groups.push(group.id.clone());
                            report.dropped.extend(dropped);
                        }
                        Err(error) => errors.push(error),
                    }
                }
                Err(found) => errors.extend(found),
            },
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
        match lower_edit(statements, existing, &known, &definitions) {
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

/// A `group` block lowered as a group. Its notes come back with it.
fn group_block(
    group: &crate::ast::Group,
    known: &[(String, Callee)],
    definitions: &[(String, GraphDocument)],
) -> Result<(GroupEntry, Vec<Note>), Vec<Error>> {
    crate::lower::lower_block(group, known, definitions)
}

/// The command that replaces a user group's definition, and the links its instances lose.
fn replace_group(
    id: &str,
    pos: Pos,
    definition: GraphDocument,
    definitions: &[(String, GraphDocument)],
) -> Result<(Value, Vec<String>), Error> {
    let exists = definitions.iter().any(|(k, _)| k == id);
    if !exists || id == ROOT_ID || id.starts_with("std-") {
        return Err(Error::new(
            pos,
            Code::UnknownName,
            format!("no group \"{id}\" in this project to replace; add it in the editor first"),
        ));
    }
    let mut dropped = Vec::new();
    let inputs: Vec<&str> = definition.inputs.iter().map(|h| h.id.as_str()).collect();
    let outputs: Vec<&str> = definition.outputs.iter().map(|h| h.id.as_str()).collect();
    for (_, doc) in definitions {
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
    Ok((command, dropped))
}
