//! Matching the nodes an edit describes to the document's, and the commands that
//! make the document match. A described node matches an existing node with the
//! same type, group, settings and links, its inputs' sources matched in turn;
//! literal values don't take part, so a changed value keeps the node's id. A
//! `let` that names a node replaces it: the same type is updated in place, another
//! type is a new node that takes over the links the old one's sockets still have.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::{Value, json};
use shader_graph::graph::{GraphDocument, GraphModel, GraphNode, Point};
use shader_graph::types::{InputValue, NodeData};

use super::Report;
use crate::ast::Pos;
use crate::error::{Code, Error};
use crate::lower::{EditGraph, Link, SetValue};

/// The edges into one node, by input: the edge id, its source and the output it reads.
type InputEdges = BTreeMap<String, Vec<(String, String, String)>>;

/// A node the text describes, as the builder made it.
struct Want {
    id: String,
    node: GraphNode,
    inputs: BTreeMap<String, Vec<Src>>,
    name: Option<String>,
    /// The existing node a `let` names, which this node replaces or updates.
    target: Option<String>,
    target_pos: Pos,
}

/// Where a link into a described node comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Src {
    Existing { node: String, handle: String },
    Want { node: String, handle: String },
}

/// A node reference in a command: an id the document has, or a ref the batch made.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Endpoint {
    Id(String),
    Ref(String),
}

impl Endpoint {
    fn json(&self) -> Value {
        match self {
            Endpoint::Id(id) => Value::String(id.clone()),
            Endpoint::Ref(name) => json!({ "ref": name }),
        }
    }
}

pub(super) struct Planned {
    pub commands: Vec<Value>,
    pub report: Report,
}

pub(super) fn plan(
    model: &GraphModel,
    doc: &GraphDocument,
    path: &[String],
    graph: EditGraph,
) -> Result<Planned, Vec<Error>> {
    let handles = shader_graph::graph::group_text::node_handles(doc).unwrap_or_default();
    let name_of = |id: &str| -> String {
        doc.node(id)
            .and_then(|n| n.data.name.clone())
            .or_else(|| handles.get(id).cloned())
            .unwrap_or_else(|| id.to_owned())
    };
    let mut errors = Vec::new();

    // The described nodes, with their inputs' sources in the document's terms.
    let raw_ids: HashSet<&str> = graph.raw.nodes.iter().map(|n| n.id.as_str()).collect();
    let mut wants: Vec<Want> = graph
        .raw
        .nodes
        .iter()
        .filter(|n| {
            n.node_type != shader_graph::graph::GROUP_INPUT
                && n.node_type != shader_graph::graph::GROUP_OUTPUT
        })
        .map(|node| Want {
            id: node.id.clone(),
            node: node.clone(),
            inputs: BTreeMap::new(),
            name: None,
            target: None,
            target_pos: Pos { line: 1, column: 1 },
        })
        .collect();
    let want_index: HashMap<String, usize> = wants
        .iter()
        .enumerate()
        .map(|(i, w)| (w.id.clone(), i))
        .collect();
    for edge in &graph.raw.edges {
        let Some(&target) = want_index.get(&edge.target) else {
            continue;
        };
        let src = if want_index.contains_key(&edge.source) {
            Some(Src::Want {
                node: edge.source.clone(),
                handle: edge.source_handle.clone(),
            })
        } else if raw_ids.contains(edge.source.as_str()) {
            graph
                .sources
                .get(&edge.source_handle)
                .map(|o| Src::Existing {
                    node: o.node.clone(),
                    handle: o.handle.clone(),
                })
        } else {
            None
        };
        if let Some(src) = src {
            wants[target]
                .inputs
                .entry(edge.target_handle.clone())
                .or_default()
                .push(src);
        }
    }

    // `let`s: a name binds a new node, or replaces the existing node it names.
    let mut let_names: HashSet<String> = HashSet::new();
    for let_ in &graph.lets {
        if !let_names.insert(let_.name.clone()) {
            errors.push(Error::new(
                let_.pos,
                Code::Reassign,
                format!("\"{}\" is bound twice in this edit", let_.name),
            ));
            continue;
        }
        let Some(head) = &let_.head else { continue };
        let Link::Node { node, .. } = head else {
            errors.push(Error::new(
                let_.pos,
                Code::Type,
                format!(
                    "\"{}\" is an existing node's output, so no node is made for it; use the output inline or give it a `let` of its own call",
                    let_.name
                ),
            ));
            continue;
        };
        let Some(&i) = want_index.get(node) else {
            continue;
        };
        match &let_.target {
            Some(target) => {
                if wants[i].target.is_some() {
                    errors.push(Error::new(
                        let_.pos,
                        Code::Reassign,
                        format!("\"{}\" names a node this edit already sets", let_.name),
                    ));
                    continue;
                }
                wants[i].target = Some(target.clone());
                wants[i].target_pos = let_.pos;
                if !let_.name.starts_with('_') {
                    wants[i].name = Some(let_.name.clone());
                }
            }
            None => wants[i].name = Some(let_.name.clone()),
        }
    }

    // Sockets a `name.socket = value` sets on existing nodes.
    let mut set_targets: HashSet<(String, String)> = HashSet::new();
    for set in &graph.sets {
        set_targets.insert((set.target.clone(), set.socket.clone()));
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    // Matching. Each existing node is matched at most once. A node with links
    // matches a node with the same links; a node without any matches only an
    // existing node with the same literal values, or one that already feeds the
    // matched reader the node feeds, so an unrelated node is never taken over.
    let settings_of = |node: &GraphNode| -> Vec<(String, String)> {
        model
            .resolve_descriptor(node)
            .settings
            .iter()
            .map(|s| (s.key.to_owned(), s.value(&node.data).to_owned()))
            .collect()
    };
    let signature = |node: &GraphNode, inputs: &BTreeMap<String, Vec<(String, String)>>| {
        format!(
            "{}|{}|{:?}|{:?}",
            node.node_type,
            node.definition_ref().unwrap_or(""),
            settings_of(node),
            inputs
        )
    };
    let values_of = |node: &GraphNode| -> String {
        let descriptor = model.resolve_descriptor(node);
        let mut values: Vec<(String, String)> = node
            .data
            .values
            .iter()
            .filter(|(h, v)| Some(*v) != descriptor.default_value(h))
            .map(|(h, v)| (h.clone(), format!("{v:?}")))
            .collect();
        values.sort();
        format!("{values:?}")
    };
    let mut existing_inputs: HashMap<String, InputEdges> = HashMap::new();
    for edge in doc.edges() {
        existing_inputs
            .entry(edge.target.clone())
            .or_default()
            .entry(edge.target_handle.clone())
            .or_default()
            .push((
                edge.id.clone(),
                edge.source.clone(),
                edge.source_handle.clone(),
            ));
    }
    let mut sig_index: HashMap<String, Vec<String>> = HashMap::new();
    let mut exact_index: HashMap<String, Vec<String>> = HashMap::new();
    let mut existing_sig: HashMap<String, String> = HashMap::new();
    for node in doc.nodes() {
        let links: BTreeMap<String, Vec<(String, String)>> = existing_inputs
            .get(&node.id)
            .map(|inputs| {
                inputs
                    .iter()
                    .map(|(h, edges)| {
                        let mut sources: Vec<(String, String)> = edges
                            .iter()
                            .map(|(_, s, sh)| (s.clone(), sh.clone()))
                            .collect();
                        sources.sort();
                        (h.clone(), sources)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let sig = signature(node, &links);
        exact_index
            .entry(format!("{sig}#{}", values_of(node)))
            .or_default()
            .push(node.id.clone());
        sig_index
            .entry(sig.clone())
            .or_default()
            .push(node.id.clone());
        existing_sig.insert(node.id.clone(), sig);
    }

    // Each described node's readers: the reader's index, the input it feeds and the output it reads.
    let mut readers: Vec<Vec<(usize, String, String)>> = vec![Vec::new(); wants.len()];
    for (r, reader) in wants.iter().enumerate() {
        for (input, srcs) in &reader.inputs {
            for src in srcs {
                if let Src::Want { node, handle } = src
                    && let Some(&i) = want_index.get(node)
                {
                    readers[i].push((r, input.clone(), handle.clone()));
                }
            }
        }
    }

    let mut matched: HashMap<String, String> = HashMap::new(); // want id -> existing id
    let mut claimed: HashSet<String> = HashSet::new();
    let mut replaced: Vec<String> = Vec::new(); // existing nodes a new node takes over from
    for want in &wants {
        if let Some(target) = &want.target {
            if !doc.nodes().iter().any(|n| n.id == *target) {
                continue;
            }
            if claimed.contains(target) {
                errors.push(Error::new(
                    want.target_pos,
                    Code::Reassign,
                    format!(
                        "\"{}\" is already set by another part of this edit",
                        name_of(target)
                    ),
                ));
                continue;
            }
            claimed.insert(target.clone());
            let existing = doc.node(target).expect("checked");
            if existing.node_type == want.node.node_type
                && existing.definition_ref().unwrap_or("")
                    == want.node.definition_ref().unwrap_or("")
            {
                matched.insert(want.id.clone(), target.clone());
            } else {
                replaced.push(target.clone());
            }
        }
    }

    let order = dependency_order(&wants, &want_index);
    let mut progress = true;
    while progress {
        progress = false;
        let forward = &order;
        let backward: Vec<usize> = order.iter().rev().copied().collect();
        for &i in forward.iter().chain(backward.iter()) {
            let want = &wants[i];
            if want.target.is_some() || matched.contains_key(&want.id) {
                continue;
            }
            let Some(resolved) = resolve_links(want, &matched) else {
                continue;
            };
            let sig = signature(&want.node, &resolved);
            let exact = format!("{sig}#{}", values_of(&want.node));
            let slot: Vec<String> = readers[i]
                .iter()
                .filter_map(|(r, input, handle)| {
                    let reader_id = matched.get(&wants[*r].id)?;
                    let edges = existing_inputs.get(reader_id)?.get(input)?;
                    Some(
                        edges
                            .iter()
                            .filter(|(_, _, sh)| sh == handle)
                            .map(|(_, source, _)| source.clone())
                            .collect::<Vec<_>>(),
                    )
                })
                .flatten()
                .collect();
            let is_leaf = want.inputs.is_empty();
            let found = slot
                .iter()
                .find(|id| !claimed.contains(*id) && existing_sig.get(*id) == Some(&sig))
                .or_else(|| {
                    exact_index
                        .get(&exact)
                        .and_then(|ids| ids.iter().find(|id| !claimed.contains(*id)))
                })
                .or_else(|| {
                    if is_leaf {
                        return None;
                    }
                    sig_index
                        .get(&sig)
                        .and_then(|ids| ids.iter().find(|id| !claimed.contains(*id)))
                })
                .cloned();
            if let Some(id) = found {
                claimed.insert(id.clone());
                matched.insert(want.id.clone(), id);
                progress = true;
            }
        }
    }

    // A sink with no structural match takes the first unclaimed sink of its type, updating its inputs.
    for want in &wants {
        if want.target.is_some() || matched.contains_key(&want.id) {
            continue;
        }
        let group = want.node.definition_ref().unwrap_or("");
        if model.resolve_descriptor(&want.node).outputs.is_empty() {
            let sink = doc.nodes().iter().find(|n| {
                n.node_type == want.node.node_type
                    && n.definition_ref().unwrap_or("") == group
                    && !claimed.contains(&n.id)
                    && model.resolve_descriptor(n).outputs.is_empty()
            });
            if let Some(sink) = sink {
                claimed.insert(sink.id.clone());
                matched.insert(want.id.clone(), sink.id.clone());
            }
        }
    }

    // The wanted nodes that aren't matched are added.
    let mut commands: Vec<Value> = Vec::new();
    let mut report = Report::default();
    let refs: HashMap<String, String> = wants
        .iter()
        .enumerate()
        .map(|(i, w)| (w.id.clone(), format!("n{i}")))
        .collect();
    let endpoint = |src: &Src| -> Endpoint {
        match src {
            Src::Existing { node, .. } => Endpoint::Id(node.clone()),
            Src::Want { node, .. } => match matched.get(node) {
                Some(id) => Endpoint::Id(id.clone()),
                None => Endpoint::Ref(refs.get(node).cloned().unwrap_or_default()),
            },
        }
    };
    let handle_of = |src: &Src| -> String {
        match src {
            Src::Existing { handle, .. } | Src::Want { handle, .. } => handle.clone(),
        }
    };

    commands.push(json!({ "kind": "jumpToPath", "args": { "path": path } }));

    let mut positions: Vec<(String, Point)> = doc
        .nodes()
        .iter()
        .map(|n| (n.id.clone(), n.position))
        .collect();
    let min_x = positions
        .iter()
        .map(|(_, p)| p.x)
        .fold(f64::INFINITY, f64::min);
    let mut placed_pos: HashMap<String, Point> = HashMap::new();

    for &i in &order {
        let want = &wants[i];
        if matched.contains_key(&want.id) {
            continue;
        }
        let source_points: Vec<Point> = want
            .inputs
            .values()
            .flatten()
            .filter_map(|s| match s {
                Src::Existing { node, .. } => doc.node(node).map(|n| n.position),
                Src::Want { node, .. } => matched
                    .get(node)
                    .and_then(|id| doc.node(id).map(|n| n.position))
                    .or_else(|| placed_pos.get(node).copied()),
            })
            .collect();
        let base = if source_points.is_empty() {
            Point {
                x: if min_x.is_finite() {
                    min_x - 260.0
                } else {
                    0.0
                },
                y: 0.0,
            }
        } else {
            let x = source_points
                .iter()
                .map(|p| p.x)
                .fold(f64::NEG_INFINITY, f64::max);
            let y = source_points.iter().map(|p| p.y).sum::<f64>() / source_points.len() as f64;
            Point { x: x + 260.0, y }
        };
        let position = free_position(base, &positions);
        positions.push((want.id.clone(), position));
        placed_pos.insert(want.id.clone(), position);

        let reference = refs.get(&want.id).cloned().unwrap_or_default();
        let mut data: NodeData = want.node.data.clone();
        data.name = None;
        let data_json = serde_json::to_value(&data).map_err(|e| {
            vec![Error::new(
                Pos { line: 1, column: 1 },
                Code::Type,
                e.to_string(),
            )]
        })?;
        let added = if want.node.definition_ref().is_some() {
            json!({ "kind": "addFromLibrary", "ref": reference, "args": {
                "definitionRef": want.node.definition_ref(),
                "position": position,
                "data": data_json,
            }})
        } else {
            json!({ "kind": "addNode", "ref": reference, "args": {
                "nodeType": want.node.node_type,
                "position": position,
                "data": data_json,
            }})
        };
        commands.push(added);
        let target = Endpoint::Ref(reference.clone()).json();
        for (handle, srcs) in &want.inputs {
            for src in srcs {
                commands.push(json!({ "kind": "connect", "args": { "connection": {
                    "source": endpoint(src).json(),
                    "sourceHandle": handle_of(src),
                    "target": target,
                    "targetHandle": handle,
                }}}));
            }
        }
        // A name a replaced node held is free only once that node is deleted, so it's set after the deletes.
        if let Some(name) = &want.name
            && want.target.is_none()
        {
            commands
                .push(json!({ "kind": "setNodeName", "args": { "nodeId": target, "name": name } }));
        }
        report.added.push(match &want.name {
            Some(name) => name.clone(),
            None => want.node.node_type.clone(),
        });
    }

    // Matched nodes: the settings, label, name, links and literal values that differ.
    for &i in &order {
        let want = &wants[i];
        let Some(existing_id) = matched.get(&want.id).cloned() else {
            continue;
        };
        let Some(existing) = doc.node(&existing_id) else {
            continue;
        };
        let mut ops = Vec::new();
        let descriptor = model.resolve_descriptor(&want.node);
        let existing_descriptor = model.resolve_descriptor(existing);
        for setting in &descriptor.settings {
            let wanted = setting.value(&want.node.data);
            if wanted != setting.value(&existing.data) {
                ops.push(json!({ "kind": "setSetting", "args": { "nodeId": existing_id, "key": setting.key, "value": wanted } }));
            }
        }
        if let Some(label) = &want.node.data.label
            && existing.data.label.as_ref() != Some(label)
        {
            ops.push(json!({ "kind": "setNodeLabel", "args": { "nodeId": existing_id, "label": label } }));
        }
        if let Some(name) = &want.name
            && existing.data.name.as_ref() != Some(name)
        {
            ops.push(
                json!({ "kind": "setNodeName", "args": { "nodeId": existing_id, "name": name } }),
            );
        }
        let mut handles: BTreeSet<String> = existing_descriptor
            .inputs
            .iter()
            .map(|i| i.id.clone())
            .chain(descriptor.inputs.iter().map(|i| i.id.clone()))
            .chain(want.inputs.keys().cloned())
            .collect();
        if let Some(links) = existing_inputs.get(&existing_id) {
            handles.extend(links.keys().cloned());
        }
        for handle in handles {
            let wanted: Vec<Src> = want.inputs.get(&handle).cloned().unwrap_or_default();
            let existing_edges: Vec<(String, String, String)> = existing_inputs
                .get(&existing_id)
                .and_then(|m| m.get(&handle))
                .cloned()
                .unwrap_or_default();
            let wanted_ends: Vec<(Endpoint, String)> =
                wanted.iter().map(|s| (endpoint(s), handle_of(s))).collect();
            let mut used = vec![false; wanted_ends.len()];
            let mut stale: Vec<String> = Vec::new();
            for (edge_id, source, source_handle) in &existing_edges {
                let hit = wanted_ends.iter().enumerate().position(|(k, (e, h))| {
                    !used[k] && *e == Endpoint::Id(source.clone()) && h == source_handle
                });
                match hit {
                    Some(k) => used[k] = true,
                    None => stale.push(edge_id.clone()),
                }
            }
            if !stale.is_empty() {
                ops.push(
                    json!({ "kind": "deleteNodes", "args": { "nodeIds": [], "edgeIds": stale } }),
                );
            }
            for (k, (end, source_handle)) in wanted_ends.iter().enumerate() {
                if used[k] {
                    continue;
                }
                ops.push(json!({ "kind": "connect", "args": { "connection": {
                    "source": end.json(),
                    "sourceHandle": source_handle,
                    "target": existing_id,
                    "targetHandle": handle,
                }}}));
            }
            if wanted.is_empty() {
                let default = descriptor.default_value(&handle).copied();
                let effective = |value: Option<&InputValue>, base: Option<InputValue>| {
                    value.copied().filter(|v| Some(*v) != base)
                };
                let wanted_value = effective(want.node.data.values.get(&handle), default);
                let existing_value = effective(
                    existing.data.values.get(&handle),
                    existing_descriptor.default_value(&handle).copied(),
                );
                if wanted_value != existing_value {
                    ops.push(json!({ "kind": "setInputValue", "args": {
                        "nodeId": existing_id,
                        "input": handle,
                        "value": wanted_value,
                    }}));
                }
            }
        }
        if !ops.is_empty() {
            report.changed.push(name_of(&existing_id));
            commands.extend(ops);
        }
    }

    // Replaced nodes: the new node takes over the links their sockets still have.
    let mut removed: Vec<String> = Vec::new();
    for old in &replaced {
        let Some(want) = wants
            .iter()
            .find(|w| w.target.as_deref() == Some(old.as_str()))
        else {
            continue;
        };
        let new_ref = refs.get(&want.id).cloned().unwrap_or_default();
        let descriptor = model.resolve_descriptor(&want.node);
        let new_outputs: Vec<String> = descriptor.outputs.iter().map(|o| o.id.clone()).collect();
        for edge in doc.edges_from(old) {
            if replaced.contains(&edge.target) {
                continue;
            }
            let wanted_here = wants
                .iter()
                .find(|w| matched.get(&w.id) == Some(&edge.target))
                .is_some_and(|w| w.inputs.contains_key(&edge.target_handle));
            if wanted_here {
                continue;
            }
            if new_outputs.contains(&edge.source_handle) {
                commands.push(json!({ "kind": "connect", "args": { "connection": {
                    "source": Endpoint::Ref(new_ref.clone()).json(),
                    "sourceHandle": edge.source_handle,
                    "target": edge.target,
                    "targetHandle": edge.target_handle,
                }}}));
            } else {
                report.dropped.push(format!(
                    "{} output {} to {} input {}",
                    name_of(old),
                    edge.source_handle,
                    name_of(&edge.target),
                    edge.target_handle
                ));
            }
        }
    }

    // `name.socket = value`: a link from a node, or a literal that replaces the links.
    for set in &graph.sets {
        if replaced.contains(&set.target) {
            continue;
        }
        let target_endpoint = Endpoint::Id(set.target.clone());
        match &set.value {
            SetValue::Link(link) => {
                let source = match link {
                    Link::Existing(o) => Endpoint::Id(o.node.clone()),
                    Link::Node { node, .. } => match matched.get(node) {
                        Some(id) => Endpoint::Id(id.clone()),
                        None => Endpoint::Ref(refs.get(node).cloned().unwrap_or_default()),
                    },
                };
                let handle = match link {
                    Link::Existing(o) => o.handle.clone(),
                    Link::Node { handle, .. } => handle.clone(),
                };
                commands.push(json!({ "kind": "connect", "args": { "connection": {
                    "source": source.json(),
                    "sourceHandle": handle,
                    "target": target_endpoint.json(),
                    "targetHandle": set.socket,
                }}}));
            }
            SetValue::Literal(value) => {
                let edges: Vec<String> = existing_inputs
                    .get(&set.target)
                    .and_then(|m| m.get(&set.socket))
                    .map(|v| v.iter().map(|(id, _, _)| id.clone()).collect())
                    .unwrap_or_default();
                if !edges.is_empty() {
                    commands.push(json!({ "kind": "deleteNodes", "args": { "nodeIds": [], "edgeIds": edges } }));
                }
                commands.push(json!({ "kind": "setInputValue", "args": {
                    "nodeId": set.target,
                    "input": set.socket,
                    "value": value,
                }}));
            }
        }
        report.changed.push(name_of(&set.target));
    }

    // Renames and deletes.
    for rename in &graph.renames {
        commands.push(json!({ "kind": "setNodeName", "args": { "nodeId": rename.target, "name": rename.name } }));
        report.changed.push(name_of(&rename.target));
    }
    let mut deletes: Vec<String> = graph.deletes.iter().map(|d| d.target.clone()).collect();
    deletes.extend(replaced.iter().cloned());
    for id in &deletes {
        commands.push(json!({ "kind": "deleteNodes", "args": { "nodeIds": [id], "edgeIds": [] } }));
        removed.push(name_of(id));
    }
    for want in &wants {
        if let (Some(name), Some(_)) = (&want.name, &want.target)
            && !matched.contains_key(&want.id)
        {
            let reference = refs.get(&want.id).cloned().unwrap_or_default();
            commands.push(json!({ "kind": "setNodeName", "args": { "nodeId": Endpoint::Ref(reference).json(), "name": name } }));
        }
    }
    report.removed = removed;
    Ok(Planned { commands, report })
}

/// The wanted nodes, each after the nodes it reads.
fn dependency_order(wants: &[Want], index: &HashMap<String, usize>) -> Vec<usize> {
    fn visit(
        i: usize,
        wants: &[Want],
        index: &HashMap<String, usize>,
        seen: &mut [bool],
        out: &mut Vec<usize>,
    ) {
        if seen[i] {
            return;
        }
        seen[i] = true;
        for srcs in wants[i].inputs.values() {
            for src in srcs {
                if let Src::Want { node, .. } = src
                    && let Some(&j) = index.get(node)
                {
                    visit(j, wants, index, seen, out);
                }
            }
        }
        out.push(i);
    }
    let mut seen = vec![false; wants.len()];
    let mut out = Vec::with_capacity(wants.len());
    for i in 0..wants.len() {
        visit(i, wants, index, &mut seen, &mut out);
    }
    out
}

/// A node's links, with each source a described node stands for by its matched
/// node. `None` while one of the sources has no match yet.
fn resolve_links(
    want: &Want,
    matched: &HashMap<String, String>,
) -> Option<BTreeMap<String, Vec<(String, String)>>> {
    want.inputs
        .iter()
        .map(|(h, srcs)| {
            let list = srcs
                .iter()
                .map(|s| match s {
                    Src::Existing { node, handle } => Some((node.clone(), handle.clone())),
                    Src::Want { node, handle } => {
                        matched.get(node).map(|m| (m.clone(), handle.clone()))
                    }
                })
                .collect::<Option<Vec<_>>>()?;
            Some((h.clone(), list))
        })
        .collect()
}

/// The nearest spot to `base` where a node of the editor's size doesn't cover another.
fn free_position(base: Point, placed: &[(String, Point)]) -> Point {
    let mut at = base;
    let clear = |p: Point| {
        placed
            .iter()
            .all(|(_, q)| (p.x - q.x).abs() >= 240.0 || (p.y - q.y).abs() >= 140.0)
    };
    while !clear(at) {
        at.y += 160.0;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::free_position;
    use shader_graph::graph::Point;

    #[test]
    fn a_node_moves_down_past_one_it_would_cover() {
        let placed = vec![("a".to_owned(), Point { x: 300.0, y: 0.0 })];
        let at = free_position(Point { x: 310.0, y: 10.0 }, &placed);
        assert_eq!(at.y, 170.0);
        assert_eq!(at.x, 310.0);
    }
}
