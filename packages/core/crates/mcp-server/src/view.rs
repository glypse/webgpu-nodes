//! Compact answers for agents: what a project holds, what a batch changed,
//! the catalog, the graph and the diagnostics.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use shader_graph::catalog::{self, EntryKind};
use shader_graph::graph::queries::project_json_text;
use shader_graph::graph::{
    Command, GraphModel, GraphNode, GraphProject, LoadError, NODE_GROUP, Point, ROOT_ID,
    load_error_json, project_issues,
};
use shader_graph::graph::{GroupRef, IdSource};

use crate::session::Loaded;

/// Commands that manage the session itself, not the project: they have their own tools.
fn is_session_command(command: &Command) -> Option<&'static str> {
    Some(match command {
        Command::LoadFromString { .. } => "project_open",
        Command::Undo => "undo",
        Command::Redo => "redo",
        Command::BeginGesture | Command::EndGesture => {
            "graph_apply already groups its commands into one step"
        }
        Command::RecordHistory | Command::MarkSaved => "project_save marks the project saved",
        _ => return None,
    })
}

pub fn info(loaded: &Loaded) -> String {
    let project = loaded.model.project();
    let mut out = String::new();
    let place = loaded.path.as_ref().map_or("unsaved".to_owned(), |p| {
        format!("{} ({:?})", p.display(), loaded.format)
    });
    out.push_str(&format!("project: {place}\n"));
    let timing = &project.settings.timing;
    out.push_str(&format!(
        "settings: {}x{} canvas, {} fps, {:?} colour\n",
        project.settings.canvas.width,
        project.settings.canvas.height,
        timing.fps,
        project.settings.color_space,
    ));
    let root = project.root();
    out.push_str(&format!(
        "root: {} nodes, {} links\n",
        root.nodes().len(),
        root.edges().len()
    ));
    let groups: Vec<String> = project
        .definitions
        .iter()
        .filter(|(key, _)| key.as_str() != ROOT_ID)
        .map(|(key, doc)| {
            format!(
                "{} \"{}\" ({} nodes)",
                key,
                doc.label.clone().unwrap_or_default(),
                doc.nodes().len()
            )
        })
        .collect();
    out.push_str(&format!(
        "groups: {}{}\n",
        groups.len(),
        if groups.is_empty() {
            String::new()
        } else {
            format!(": {}", groups.join("; "))
        }
    ));
    out.push_str(&format!("assets: {}\n", project.assets.len()));
    for asset in &project.assets {
        let present = if loaded.files.contains_key(asset.file()) {
            "file loaded"
        } else {
            "file missing"
        };
        out.push_str(&format!(
            "  {} \"{}\" {:?} {} ({present})\n",
            asset.id(),
            asset.file_info().name,
            asset.kind(),
            asset.file()
        ));
    }
    let counts = loaded.model.history_counts();
    out.push_str(&format!(
        "history: {} undo, {} redo; unsaved changes: {}",
        counts.undo,
        counts.redo,
        loaded.model.has_unsaved_changes()
    ));
    out
}

/// Applies `commands` to `model` as one undo step, or, with `dry_run`, to a copy
/// of it. Every command is checked against a copy first, so a bad one leaves
/// the open project as it was.
pub fn apply(
    model: &mut GraphModel,
    commands: Vec<Value>,
    dry_run: bool,
) -> Result<String, String> {
    let mut parsed = Vec::with_capacity(commands.len());
    let mut kinds = Vec::with_capacity(commands.len());
    for (index, value) in commands.into_iter().enumerate() {
        kinds.push(
            value
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_owned(),
        );
        let command: Command = serde_json::from_value(value).map_err(|e| {
            format!(
                "command {index} doesn't parse: {e}. Commands are {{\"kind\": \"camelCaseName\", \"args\": {{...}}}}, as in the editor's Command enum."
            )
        })?;
        if let Some(tool) = is_session_command(&command) {
            return Err(format!(
                "command {index} can't be used here: use {tool} instead."
            ));
        }
        parsed.push(command);
    }

    let before = parse_json(&project_json_text(model).map_err(|e| e.to_string())?)?;
    let project = GraphProject::from_json(&project_json_text(model).map_err(|e| e.to_string())?)
        .map_err(|e| format!("the open project no longer loads: {e}"))?;
    let mut scratch = GraphModel::with_ids(project, IdSource::Random);
    let mut results = Vec::with_capacity(parsed.len());
    for (index, command) in parsed.iter().enumerate() {
        let applied = scratch
            .apply(command)
            .map_err(|e| failure(index, &kinds[index], &e.to_string()))?;
        results.push(applied.result);
    }
    let after_scratch = parse_json(&project_json_text(&scratch).map_err(|e| e.to_string())?)?;
    let diff = diff(&before, &after_scratch);

    if !dry_run {
        model
            .apply(&Command::BeginGesture)
            .map_err(|e| e.to_string())?;
        let counts = model.history_counts();
        for (index, command) in parsed.iter().enumerate() {
            if let Err(error) = model.apply(command) {
                // Validated on the copy, so this is unexpected: roll back the step.
                let _ = model.apply(&Command::EndGesture);
                if model.history_counts().undo > counts.undo {
                    model.undo();
                }
                return Err(failure(index, &kinds[index], &error.to_string()));
            }
        }
        model
            .apply(&Command::EndGesture)
            .map_err(|e| e.to_string())?;
    }

    let mut out = format!(
        "{} {} command(s) as one undo step{}: {}",
        if dry_run { "dry run of" } else { "applied" },
        parsed.len(),
        if dry_run { " (nothing changed)" } else { "" },
        diff.summary()
    );
    let shown: Vec<String> = results
        .iter()
        .enumerate()
        .filter(|(_, value)| !value.is_null())
        .map(|(index, value)| {
            let text = value.to_string();
            let text = if text.len() > 200 {
                format!("{}...", &text[..200])
            } else {
                text
            };
            format!("#{index} {text}")
        })
        .collect();
    if !shown.is_empty() {
        out.push_str(&format!("\nresults: {}", shown.join(" | ")));
    }
    Ok(out)
}

fn failure(index: usize, kind: &str, message: &str) -> String {
    format!(
        "command {index} ({kind}) failed: {message}. Nothing was applied; fix this command and send the batch again."
    )
}

fn parse_json(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|e| e.to_string())
}

/// Node and link changes between two saved projects, by document.
#[derive(Default)]
pub struct Diff {
    added_nodes: Vec<String>,
    changed_nodes: Vec<String>,
    removed_nodes: Vec<String>,
    added_links: usize,
    removed_links: usize,
    documents_added: Vec<String>,
    documents_removed: Vec<String>,
}

impl Diff {
    fn summary(&self) -> String {
        let mut parts = vec![format!(
            "+{} node(s){}, ~{} node(s), -{} node(s), +{} link(s), -{} link(s)",
            self.added_nodes.len(),
            if self.added_nodes.is_empty() {
                String::new()
            } else {
                format!(" [{}]", self.added_nodes.join(", "))
            },
            self.changed_nodes.len(),
            self.removed_nodes.len(),
            self.added_links,
            self.removed_links,
        )];
        if !self.documents_added.is_empty() {
            parts.push(format!("groups added: {}", self.documents_added.join(", ")));
        }
        if !self.documents_removed.is_empty() {
            parts.push(format!(
                "groups removed: {}",
                self.documents_removed.join(", ")
            ));
        }
        parts.join("; ")
    }
}

fn index_by_id(list: Option<&Value>) -> BTreeMap<String, Value> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| Some((item.get("id")?.as_str()?.to_owned(), item.clone())))
        .collect()
}

pub fn diff(before: &Value, after: &Value) -> Diff {
    let mut diff = Diff::default();
    let docs_before = before.get("definitions").and_then(Value::as_object);
    let docs_after = after.get("definitions").and_then(Value::as_object);
    let empty = serde_json::Map::new();
    let docs_before = docs_before.unwrap_or(&empty);
    let docs_after = docs_after.unwrap_or(&empty);
    for key in docs_after.keys().filter(|k| !docs_before.contains_key(*k)) {
        diff.documents_added.push(key.clone());
    }
    for key in docs_before.keys().filter(|k| !docs_after.contains_key(*k)) {
        diff.documents_removed.push(key.clone());
    }
    for (key, doc_after) in docs_after {
        let doc_before = docs_before.get(key).cloned().unwrap_or(Value::Null);
        let nodes_before = index_by_id(doc_before.get("nodes"));
        let nodes_after = index_by_id(doc_after.get("nodes"));
        for (id, node) in &nodes_after {
            match nodes_before.get(id) {
                None => diff.added_nodes.push(id.clone()),
                Some(old) if old != node => diff.changed_nodes.push(id.clone()),
                Some(_) => {}
            }
        }
        diff.removed_nodes.extend(
            nodes_before
                .keys()
                .filter(|id| !nodes_after.contains_key(*id))
                .cloned(),
        );
        let links_before = index_by_id(doc_before.get("edges"));
        let links_after = index_by_id(doc_after.get("edges"));
        diff.added_links += links_after
            .iter()
            .filter(|(id, link)| links_before.get(*id) != Some(link))
            .count();
        diff.removed_links += links_before
            .keys()
            .filter(|id| !links_after.contains_key(*id))
            .count();
    }
    diff
}

/// The catalog entries matching `query`, one line each, with their sockets.
pub fn catalog_search(model: &GraphModel, query: &str, limit: usize) -> Result<String, String> {
    let entries = catalog::add_menu_entries(model);
    let results = catalog::search_entries(&entries, query, &|_| true);
    if results.is_empty() {
        return Ok(format!("no entries match \"{query}\""));
    }
    let lines: Vec<String> = results
        .iter()
        .take(limit)
        .map(|result| {
            let entry = &result.entry;
            let (kind, probe) = match &entry.kind {
                EntryKind::Node { node_type } => {
                    let mut node =
                        GraphNode::new("probe", node_type.clone(), Point { x: 0.0, y: 0.0 });
                    if let Some(data) = &entry.data {
                        node.data = data.clone();
                    }
                    ("node", Some(node))
                }
                EntryKind::Group { definition_ref } => {
                    let mut node = GraphNode::new("probe", NODE_GROUP, Point { x: 0.0, y: 0.0 });
                    node.group = Some(GroupRef {
                        definition_ref: definition_ref.clone(),
                        locked: false,
                    });
                    ("group", Some(node))
                }
                EntryKind::Zone(_) => ("zone", None),
                EntryKind::Link { .. } => ("link", None),
            };
            let sockets = match probe {
                Some(node) => {
                    let descriptor = model.resolve_descriptor(&node);
                    let inputs: Vec<String> = descriptor
                        .inputs
                        .iter()
                        .map(|input| {
                            let types: Vec<String> =
                                input.types.iter().map(|t| t.wgsl_name()).collect();
                            format!("{}:{}", input.id, types.join("|"))
                        })
                        .collect();
                    let outputs: Vec<String> = descriptor
                        .outputs
                        .iter()
                        .map(|output| format!("{}:{}", output.id, output.ty.wgsl_name()))
                        .collect();
                    format!("in [{}] out [{}]", inputs.join(" "), outputs.join(" "))
                }
                None => String::new(),
            };
            let type_part = match &entry.kind {
                EntryKind::Node { node_type } => format!(" type={node_type}"),
                EntryKind::Group { definition_ref } => format!(" group={definition_ref}"),
                _ => String::new(),
            };
            format!(
                "{} \"{}\" ({kind}){type_part} key={} {sockets}",
                entry.key, entry.label, entry.key
            )
            .trim_end()
            .to_owned()
        })
        .collect();
    Ok(lines.join("\n"))
}

/// A document's nodes and links, paged over both lists together. `group` walks
/// into group nodes by id, from the root.
pub fn graph_read(
    model: &GraphModel,
    group: &[String],
    offset: usize,
    limit: usize,
) -> Result<String, String> {
    let project = model.project();
    let mut key = ROOT_ID.to_owned();
    for id in group {
        let doc = project
            .definitions
            .get(&key)
            .ok_or_else(|| format!("no group at \"{key}\""))?;
        let node = doc.nodes().iter().find(|n| &n.id == id).ok_or_else(|| {
            format!("no node \"{id}\" in that document; group ids come from graph_read")
        })?;
        key = node
            .group
            .as_ref()
            .ok_or_else(|| format!("node \"{id}\" is not a group"))?
            .definition_ref
            .clone();
    }
    let doc = project
        .definitions
        .get(&key)
        .ok_or_else(|| format!("no document \"{key}\""))?;
    let nodes = doc.nodes();
    let edges = doc.edges();
    let total = nodes.len() + edges.len();
    let node_items: Vec<Value> = nodes
        .iter()
        .skip(offset)
        .take(limit)
        .map(|node| {
            let mut item = json!({ "id": node.id, "type": node.node_type });
            if let Some(group) = &node.group {
                item["group"] = json!(group.definition_ref);
            }
            let data = serde_json::to_value(&node.data).unwrap_or(Value::Null);
            if data.as_object().is_some_and(|o| !o.is_empty()) {
                item["data"] = data;
            }
            item
        })
        .collect();
    let link_offset = offset.saturating_sub(nodes.len());
    let link_budget = limit.saturating_sub(node_items.len());
    let link_items: Vec<Value> = edges
        .iter()
        .skip(link_offset)
        .take(link_budget)
        .map(|edge| {
            json!({
                "id": edge.id,
                "from": format!("{}.{}", edge.source, edge.source_handle),
                "to": format!("{}.{}", edge.target, edge.target_handle),
            })
        })
        .collect();
    let next = offset + node_items.len() + link_items.len();
    let answer = json!({
        "document": key,
        "label": doc.label,
        "total": total,
        "offset": offset,
        "nodes": node_items,
        "links": link_items,
        "next": (next < total).then_some(next),
    });
    serde_json::to_string(&answer).map_err(|e| e.to_string())
}

/// Issues the editor would reject, codegen and per-renderer compatibility, and assets with no file.
pub fn diagnostics(loaded: &Loaded) -> Result<String, String> {
    let model = &loaded.model;
    let issues = project_issues(model.project());
    let issues_json = if issues.is_empty() {
        Value::Null
    } else {
        load_error_json(&LoadError::InvalidGraph(issues))
    };
    let codegen = match model.generate() {
        Ok(_) => Value::Null,
        Err(error) => json!(error.to_string()),
    };
    let compatibility = match model.compatibility() {
        Ok(list) => serde_json::to_value(list).map_err(|e| e.to_string())?,
        Err(error) => json!(error.to_string()),
    };
    let missing: Vec<&str> = model
        .project()
        .assets
        .iter()
        .filter(|a| !loaded.files.contains_key(a.file()))
        .map(|a| a.id())
        .collect();
    let answer = json!({
        "ok": issues_json.is_null() && codegen.is_null(),
        "issues": issues_json,
        "codegen": codegen,
        "compatibility": compatibility,
        "assetsWithoutFile": missing,
    });
    serde_json::to_string(&answer).map_err(|e| e.to_string())
}
