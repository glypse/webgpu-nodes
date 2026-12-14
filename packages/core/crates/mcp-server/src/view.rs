//! Compact answers for agents: what a project holds, what a batch changed,
//! the catalog, the graph and the diagnostics.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use shader_graph::catalog::{self, EntryKind};
use shader_graph::graph::GroupRef;
use shader_graph::graph::queries::{Query, project_json_text};
use shader_graph::graph::{
    BatchOp, Command, GraphModel, GraphNode, GraphProject, HistoryCounts, NODE_GROUP, Point,
    ROOT_ID,
};

use schemars::JsonSchema;
use serde::Deserialize;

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

/// The project summary of a loaded project, as `project_info` shows it.
pub fn info(loaded: &Loaded) -> String {
    let place = loaded.path.as_ref().map_or("unsaved".to_owned(), |p| {
        format!("{} ({:?})", p.display(), loaded.format)
    });
    let counts = loaded.model.history_counts();
    info_text(
        loaded.model.project(),
        &place,
        counts,
        loaded.model.has_unsaved_changes(),
        &|file| loaded.files.contains_key(file),
    )
}

/// The project summary. `place` names the file, `history` and `unsaved` come
/// from whoever holds the edit history, and `has_file` tells which asset files
/// are present.
pub fn info_text(
    project: &GraphProject,
    place: &str,
    counts: HistoryCounts,
    unsaved: bool,
    has_file: &dyn Fn(&str) -> bool,
) -> String {
    let mut out = String::new();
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
        let present = if has_file(asset.file()) {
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
    out.push_str(&format!(
        "history: {} undo, {} redo; unsaved changes: {}",
        counts.undo, counts.redo, unsaved
    ));
    out
}

/// Checks a batch's commands: they parse, and none is a session command.
pub fn parse_batch(commands: Vec<Value>) -> Result<Vec<BatchOp>, String> {
    let ops: Vec<BatchOp> = serde_json::from_value(Value::Array(commands)).map_err(|e| {
        format!(
            "the commands don't parse: {e}. Commands are {{\"kind\": \"camelCaseName\", \"args\": {{...}}}}, as in the editor's Command enum, with an optional \"ref\" naming what the command creates."
        )
    })?;
    for (index, op) in ops.iter().enumerate() {
        let parsed = serde_json::from_value::<Command>(op.command.clone());
        if let Ok(command) = parsed
            && let Some(tool) = is_session_command(&command)
        {
            return Err(format!(
                "command {index} can't be used here: use {tool} instead."
            ));
        }
    }
    Ok(ops)
}

/// Applies `commands` to `model` as one batch: one undo step, all or nothing.
/// With `dry_run` the core reports the change and keeps nothing.
pub fn apply(
    model: &mut GraphModel,
    commands: Vec<Value>,
    dry_run: bool,
) -> Result<String, String> {
    let ops = parse_batch(commands)?;
    let count = ops.len();
    let before = parse_json(&project_json_text(model).map_err(|e| e.to_string())?)?;
    let applied = model
        .apply(&Command::Batch {
            ops,
            dry_run: Some(dry_run),
        })
        .map_err(|e| {
            format!("{e}. Nothing was applied; fix the failing command and send the batch again.")
        })?;
    let wire = applied.to_json().map_err(|e| e.to_string())?;
    Ok(format_applied(&before, &wire, count, dry_run))
}

/// The answer to a batch, from the `{ result, patch }` the core returns (its
/// wire form) and the project as it was before the batch.
pub fn format_applied(before: &Value, applied: &Value, count: usize, dry_run: bool) -> String {
    let diff = diff_of_patch(before, &applied["patch"]);
    let mut out = format!(
        "{} {} command(s) as one undo step{}: {}",
        if dry_run { "dry run of" } else { "applied" },
        count,
        if dry_run { " (nothing changed)" } else { "" },
        diff.summary()
    );
    let result = &applied["result"];
    let refs: Vec<String> = result["refs"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, id)| format!("{name}={}", id.as_str().unwrap_or("?")))
        .collect();
    if !refs.is_empty() {
        out.push_str(&format!("\nrefs: {}", refs.join(", ")));
    }
    let shown: Vec<String> = result["results"]
        .as_array()
        .into_iter()
        .flatten()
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
    out
}

/// The answer to a text edit: what the batch did, the change by name, and the notes.
pub fn edit_text(
    applied: &str,
    report: &group_text::edit::Report,
    notes: &[group_text::Note],
) -> String {
    let mut out = applied.to_owned();
    out.push_str(&format!("\n{}", report.summary()));
    for note in notes {
        out.push_str(&format!("\n{note}"));
    }
    out
}

/// The errors of an edit that doesn't compile, one per line, and that nothing was applied.
pub fn edit_errors(errors: &[group_text::Error]) -> String {
    let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
    format!(
        "{}\nNothing was applied; fix these lines and send the text again.",
        lines.join("\n")
    )
}

/// The answer to an undo or redo: whether it moved, and the history after it.
pub fn step_text(undo: bool, moved: bool, counts: HistoryCounts) -> String {
    let (verb, nothing) = if undo {
        ("undid", "Nothing to undo.")
    } else {
        ("redid", "Nothing to redo.")
    };
    if moved {
        format!(
            "{verb} one step; history: {} undo, {} redo",
            counts.undo, counts.redo
        )
    } else {
        nothing.to_owned()
    }
}

/// What a wire patch changed, counted as `diff` counts a before and after. A
/// node the patch upserts is added unless the project had it before.
fn diff_of_patch(before: &Value, patch: &Value) -> Diff {
    let mut diff = Diff::default();
    let docs_before = before.get("definitions").and_then(Value::as_object);
    let node_ids_before = |key: &str| -> BTreeMap<String, Value> {
        let doc = docs_before.and_then(|docs| docs.get(key));
        index_by_id(doc.and_then(|doc| doc.get("nodes")))
    };
    if let Some(added) = patch.get("added").and_then(Value::as_object) {
        for (key, doc) in added {
            diff.documents_added.push(key.clone());
            diff.added_nodes.extend(ids_of(doc.get("nodes")));
        }
    }
    for key in strings(patch.get("removed")) {
        diff.removed_nodes.extend(node_ids_before(&key).into_keys());
        diff.documents_removed.push(key);
    }
    if let Some(documents) = patch.get("documents").and_then(Value::as_object) {
        for (key, doc) in documents {
            let existing = node_ids_before(key);
            for id in ids_of(doc.get("nodes")) {
                if existing.contains_key(&id) {
                    diff.changed_nodes.push(id);
                } else {
                    diff.added_nodes.push(id);
                }
            }
            diff.removed_nodes
                .extend(strings(doc.get("removedNodeIds")));
            diff.added_links += count(doc.get("edges"));
            diff.removed_links += count(doc.get("removedEdgeIds"));
        }
    }
    diff
}

fn count(list: Option<&Value>) -> usize {
    list.and_then(Value::as_array).map_or(0, Vec::len)
}

fn strings(list: Option<&Value>) -> Vec<String> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn ids_of(list: Option<&Value>) -> Vec<String> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("id")?.as_str().map(str::to_owned))
        .collect()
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

/// The catalog entries matching `query`, one line each: the signature `signatures()`
/// writes for a node type or library group, else the entry's key, label and sockets,
/// then its description when the catalog has one.
pub fn catalog_search(model: &GraphModel, query: &str, limit: usize) -> Result<String, String> {
    let entries = catalog::add_menu_entries(model);
    let results = catalog::search_entries(&entries, query, &|_| true);
    if results.is_empty() {
        return Ok(format!("no entries match \"{query}\""));
    }
    let signatures = shader_graph::graph::group_text::signatures_by_key();
    let lines: Vec<String> = results
        .iter()
        .take(limit)
        .map(|result| {
            let entry = &result.entry;
            let line = match signatures.get(&entry.key) {
                Some(signature) => signature.clone(),
                None => fallback_line(model, entry),
            };
            match &entry.description {
                Some(description) => format!("{line} — {description}"),
                None => line,
            }
        })
        .collect();
    Ok(lines.join("\n"))
}

/// An entry the text doesn't call by name (a project group, a zone, a link): its
/// key, label, kind and sockets.
fn fallback_line(model: &GraphModel, entry: &catalog::AddMenuEntry) -> String {
    let (kind, probe) = match &entry.kind {
        EntryKind::Node { node_type } => {
            let mut node = GraphNode::new("probe", node_type.clone(), Point { x: 0.0, y: 0.0 });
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
                    let types: Vec<String> = input.types.iter().map(|t| t.wgsl_name()).collect();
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
}

/// The format `graph_read` answers in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ReadFormat {
    /// The document as group text.
    #[default]
    Text,
    /// The nodes and links as JSON, paged.
    Json,
}

/// Answers one query of the core as its JSON text.
fn answer(model: &GraphModel, query: Value) -> Result<String, String> {
    let query: Query = serde_json::from_value(query).map_err(|e| e.to_string())?;
    model.query_text(&query).map_err(|e| e.to_string())
}

/// A document's nodes and links, paged over both lists together, or its text
/// view (which is not paged). `group` walks into group nodes by id, from the root.
pub fn graph_read(
    model: &GraphModel,
    group: &[String],
    offset: usize,
    limit: usize,
    format: ReadFormat,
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
    if format == ReadFormat::Text {
        let query = if key == ROOT_ID {
            json!({ "kind": "documentAsText", "args": { "document": ROOT_ID } })
        } else {
            json!({ "kind": "groupAsText", "args": { "reference": key } })
        };
        let answer: Value =
            serde_json::from_str(&answer(model, query)?).map_err(|e| e.to_string())?;
        let field = if key == ROOT_ID { "text" } else { "source" };
        return answer[field]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "the core answered no text".to_owned());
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

/// The problems the core detects in the project, as its `diagnostics` query
/// answers them. Asset files are read here, so the core is told which exist.
pub fn diagnostics(loaded: &Loaded) -> Result<String, String> {
    let with_file: Vec<&str> = loaded
        .model
        .project()
        .assets
        .iter()
        .filter(|a| loaded.files.contains_key(a.file()))
        .map(|a| a.id())
        .collect();
    answer(
        &loaded.model,
        json!({ "kind": "diagnostics", "args": { "withFile": with_file } }),
    )
}
