//! Matching the nodes an edit describes to the document's, and the commands that
//! make the document match. A described node matches an existing node with the
//! same type, group, settings and links, its inputs' sources matched in turn;
//! literal values don't take part, so a changed value keeps the node's id. A
//! `let` that names a node replaces it: the same type is updated in place, another
//! type is a new node that takes over the links the old one's sockets still have.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::{Value, json};
use shader_graph::assets::DEFAULT_PLAYBACK;
use shader_graph::curve::linear_curve;
use shader_graph::graph::{
    BatchOp, Command, GraphDocument, GraphEdge, GraphModel, GraphNode, LAYOUT_FRAME, Point, REROUTE,
};
use shader_graph::nodes::{
    COLOR_RAMP, CUSTOM_COMPUTE, CUSTOM_WGSL, DEFAULT_CASES, MEDIA_NODE_TYPES, RENDER_TEXTURE,
    VIDEO, color_ramp_stops, render_item_format,
};
use shader_graph::ramp::{RampStop, is_ramp_stop_id};
use shader_graph::types::{
    CustomSockets, HandleDef, HandleType, InputValue, NodeData, ZoneItem, is_connection_compatible,
};
use shader_graph::zones::{
    COMPUTE_FROM_HANDLE, COMPUTE_INPUT, COMPUTE_OUTPUT, DOMAIN_SETTING, REPEAT_INPUT,
    is_zone_output, zone_max_iterations,
};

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
    mut graph: EditGraph,
) -> Result<Planned, Vec<Error>> {
    align_zone_items(doc, &mut graph);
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
    // The frame each described node is in, and the zone output a zone input is paired with.
    let frame_of: Vec<Option<usize>> = wants
        .iter()
        .map(|w| {
            w.node
                .frame
                .as_ref()
                .and_then(|f| want_index.get(f).copied())
        })
        .collect();
    let pair_of: Vec<Option<usize>> = wants
        .iter()
        .map(|w| {
            w.node
                .data
                .paired_output
                .as_ref()
                .and_then(|p| want_index.get(p).copied())
        })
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
        let inputs: BTreeMap<String, &Vec<(String, String)>> = inputs
            .iter()
            .map(|(handle, sources)| (stop_place(node, handle), sources))
            .collect();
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
            .map(|(h, v)| (stop_place(node, h), format!("{v:?}")))
            .collect();
        values.sort();
        format!("{values:?}|{}", held_of(node))
    };
    let mut existing_inputs: HashMap<String, InputEdges> = HashMap::new();
    for edge in doc.edges() {
        let (source, source_handle) = origin(doc, edge);
        existing_inputs
            .entry(edge.target.clone())
            .or_default()
            .entry(edge.target_handle.clone())
            .or_default()
            .push((edge.id.clone(), source, source_handle));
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

    // A frame is matched by its label, preferring one with the same note and tint.
    for want in &wants {
        if want.node.node_type != LAYOUT_FRAME
            || want.target.is_some()
            || matched.contains_key(&want.id)
        {
            continue;
        }
        let found = doc
            .nodes()
            .iter()
            .filter(|n| {
                n.node_type == LAYOUT_FRAME
                    && !claimed.contains(&n.id)
                    && n.data.label == want.node.data.label
            })
            .min_by_key(|n| {
                n.data.note != want.node.data.note || n.data.tint != want.node.data.tint
            });
        if let Some(found) = found {
            claimed.insert(found.id.clone());
            matched.insert(want.id.clone(), found.id.clone());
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
            // A zone's halves match the halves of one zone, whatever its settings.
            let partner = pair_of[i]
                .and_then(|j| matched.get(&wants[j].id))
                .and_then(|output| {
                    doc.nodes()
                        .iter()
                        .find(|n| n.data.paired_output.as_deref() == Some(output.as_str()))
                })
                .or_else(|| {
                    let input = (0..wants.len()).find(|&j| pair_of[j] == Some(i))?;
                    let existing = doc.node(matched.get(&wants[input].id)?)?;
                    doc.node(existing.data.paired_output.as_deref()?)
                })
                .filter(|n| n.node_type == want.node.node_type && !claimed.contains(&n.id));
            if let Some(partner) = partner {
                claimed.insert(partner.id.clone());
                matched.insert(want.id.clone(), partner.id.clone());
                progress = true;
                continue;
            }
            let Some(resolved) = resolve_links(want, &matched) else {
                continue;
            };
            let sig = signature(&want.node, &resolved);
            let exact = format!("{sig}#{}", values_of(&want.node));
            // What already feeds the input a node is written for: a matched reader's, or that
            // of an existing node a `name.socket = …` sets.
            let set_readers = graph.sets.iter().filter_map(|set| match &set.value {
                SetValue::Link(Link::Node { node, handle }) if *node == want.id => {
                    Some((set.target.clone(), set.socket.clone(), handle.clone()))
                }
                _ => None,
            });
            let fed_by = |(reader_id, input, handle): (String, String, String)| {
                let edges = existing_inputs.get(&reader_id)?.get(&input)?;
                Some(
                    edges
                        .iter()
                        .filter(|(_, _, sh)| *sh == handle)
                        .map(|(_, source, _)| source.clone())
                        .collect::<Vec<_>>(),
                )
            };
            let mut slot: Vec<String> = readers[i]
                .iter()
                .filter_map(|(r, input, handle)| {
                    Some((
                        matched.get(&wants[*r].id)?.clone(),
                        input.clone(),
                        handle.clone(),
                    ))
                })
                .filter_map(fed_by)
                .flatten()
                .collect();
            // What an existing node's input is set to is matched by a node the text writes
            // inline there, not by one a person made and named.
            slot.extend(
                set_readers
                    .filter_map(fed_by)
                    .flatten()
                    .filter(|id| shader_graph::graph::group_text::is_written_inline(doc, id)),
            );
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

    // A Custom WGSL or Custom Compute node's sockets are named by label in the text, but
    // the builder gives them ids of its own. A matched node keeps its sockets' ids, so
    // the links made to it, and the links its existing ones carry, name the sockets it
    // has. A new socket takes another id when a socket it isn't has the builder's.
    let mut renamed: HashMap<(String, String), String> = HashMap::new();
    // A ramp's stops keep the ids of the stops they stay: by position first, then in order.
    for want in &wants {
        let (Some(existing), true) = (
            matched.get(&want.id).and_then(|id| doc.node(id)),
            want.node.is(COLOR_RAMP),
        ) else {
            continue;
        };
        let wanted = color_ramp_stops(&want.node.data);
        let ids = kept_stop_ids(&wanted, &color_ramp_stops(&existing.data));
        for (stop, id) in wanted.iter().zip(ids) {
            if stop.id != id {
                renamed.insert((want.id.clone(), stop.id.clone()), id);
            }
        }
    }
    for want in &wants {
        let (Some(existing_id), true) = (
            matched.get(&want.id),
            want.node.is(CUSTOM_WGSL) || want.node.is(CUSTOM_COMPUTE),
        ) else {
            continue;
        };
        let (Some(built), Some(existing)) = (
            want.node.data.sockets.as_ref(),
            doc.node(existing_id).and_then(|n| n.data.sockets.as_ref()),
        ) else {
            continue;
        };
        for (built_list, existing_list) in [
            (&built.inputs, &existing.inputs),
            (&built.outputs, &existing.outputs),
        ] {
            for socket in built_list {
                if let Some(kept) = existing_list.iter().find(|h| h.label == socket.label) {
                    renamed.insert((want.id.clone(), socket.id.clone()), kept.id.clone());
                } else if existing_list.iter().any(|h| h.id == socket.id) {
                    let fresh = format!("{}-{}", socket.id, socket.label);
                    renamed.insert((want.id.clone(), socket.id.clone()), fresh);
                }
            }
        }
    }
    if !renamed.is_empty() {
        for want in &mut wants {
            let id = want.id.clone();
            let inputs = std::mem::take(&mut want.inputs);
            want.inputs = inputs
                .into_iter()
                .map(|(handle, srcs)| {
                    let handle = renamed
                        .get(&(id.clone(), handle.clone()))
                        .cloned()
                        .unwrap_or(handle);
                    (handle, srcs)
                })
                .collect();
            let kept = |handle: &str| renamed.get(&(id.clone(), handle.to_owned())).cloned();
            if want.node.is(COLOR_RAMP) {
                let mut ramp = color_ramp_stops(&want.node.data);
                for stop in &mut ramp {
                    if let Some(kept) = kept(&stop.id) {
                        stop.id = kept;
                    }
                }
                want.node.data.ramp = Some(ramp);
            }
            if let Some(sockets) = want.node.data.sockets.as_mut() {
                for socket in sockets.inputs.iter_mut().chain(&mut sockets.outputs) {
                    if let Some(kept) = kept(&socket.id) {
                        socket.id = kept;
                    }
                }
            }
            let values = std::mem::take(&mut want.node.data.values);
            want.node.data.values = values
                .into_iter()
                .map(|(handle, value)| (kept(&handle).unwrap_or(handle), value))
                .collect();
            for src in want.inputs.values_mut().flatten() {
                if let Src::Want { node, handle } = src
                    && let Some(kept) = renamed.get(&(node.clone(), handle.clone()))
                {
                    *handle = kept.clone();
                }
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
    let want_end = |j: usize| -> Endpoint {
        match matched.get(&wants[j].id) {
            Some(id) => Endpoint::Id(id.clone()),
            None => Endpoint::Ref(refs.get(&wants[j].id).cloned().unwrap_or_default()),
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
    let (mut nodes, mut links) = (Vec::new(), Vec::new());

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
        let mut settled = want.node.clone();
        group_builder::settle_shown(&mut settled);
        let mut data: NodeData = settled.data;
        data.name = None;
        let mut data_json = serde_json::to_value(&data).map_err(|e| {
            vec![Error::new(
                Pos { line: 1, column: 1 },
                Code::Type,
                e.to_string(),
            )]
        })?;
        if let Some(output) = pair_of[i] {
            data_json["pairedOutput"] = want_end(output).json();
        }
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
        nodes.push((i, added));
        let target = Endpoint::Ref(reference.clone()).json();
        for (handle, srcs) in &want.inputs {
            for src in srcs {
                links.push(json!({ "kind": "connect", "args": { "connection": {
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
            links
                .push(json!({ "kind": "setNodeName", "args": { "nodeId": target, "name": name } }));
        }
        report.added.push(match &want.name {
            Some(name) => name.clone(),
            None => want.node.node_type.clone(),
        });
    }
    // A zone's input names its output and reads its items from it, so the output is
    // added first, right before the input, which documents keep after it.
    let (outputs, mut nodes): (HashMap<usize, Value>, Vec<(usize, Value)>) = {
        let (outputs, others): (Vec<_>, Vec<_>) = nodes
            .into_iter()
            .partition(|(i, _)| is_zone_output(&wants[*i].node.node_type));
        (outputs.into_iter().collect(), others)
    };
    let mut outputs = outputs;
    for (i, added) in nodes.drain(..) {
        if let Some(output) = pair_of[i].and_then(|j| outputs.remove(&j)) {
            commands.push(output);
        }
        commands.push(added);
    }
    commands.extend(outputs.into_values());
    commands.extend(links);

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
        // A dispatch's settings are only valid together, and with the node's items.
        let dispatches = want.node.is(COMPUTE_OUTPUT) || want.node.is(CUSTOM_COMPUTE);
        let domain = |data: &NodeData| data.settings.get(DOMAIN_SETTING).cloned();
        let mut dispatch_changed = dispatches && domain(&want.node.data) != domain(&existing.data);
        for setting in &descriptor.settings {
            let wanted = setting.value(&want.node.data);
            if wanted == setting.value(&existing.data) {
                continue;
            }
            if dispatches {
                dispatch_changed = true;
            } else {
                ops.push(json!({ "kind": "setSetting", "args": { "nodeId": existing_id, "key": setting.key, "value": wanted } }));
            }
        }
        // Every field of a node's data is decided here, so that a new one can't
        // be left out: what a text states replaces what the node has.
        let NodeData {
            label,
            // The `let`'s, set below. Leaving a name out keeps it.
            name: _,
            // Set with the inputs, below.
            values: _,
            // Set above, each through its own command.
            settings: _,
            types,
            items,
            // The builder's id of the partner; the pair is compared by node below.
            paired_output: _,
            // Read with the zone's default filled in, below.
            max_iterations: _,
            unroll,
            cases,
            code,
            module,
            // Merged below, to keep the ids links name.
            sockets: _,
            note,
            tint,
            // How the editor shows the node: stated by attributes, else left as it is.
            hide_links,
            hide_unlinked,
            // Set below, each through its own command.
            curve,
            ramp: _,
            asset,
            playback,
        } = &want.node.data;
        // What a text doesn't state is the default: the node's curve, ramp and playback return to it.
        if want.node.is("curve") {
            let wanted = curve.clone().unwrap_or_else(linear_curve);
            if wanted != existing.data.curve.clone().unwrap_or_else(linear_curve) {
                ops.push(json!({ "kind": "setCurve", "args": { "nodeId": existing_id, "curve": wanted } }));
            }
        }
        if want.node.is(COLOR_RAMP) {
            let wanted = color_ramp_stops(&want.node.data);
            if wanted != color_ramp_stops(&existing.data) {
                ops.push(json!({ "kind": "setColorRamp", "args": { "nodeId": existing_id, "stops": wanted } }));
            }
        }
        if MEDIA_NODE_TYPES.contains(&want.node.node_type.as_str()) && *asset != existing.data.asset
        {
            ops.push(json!({ "kind": "setNodeAsset", "args": { "nodeId": existing_id, "assetId": asset } }));
        }
        if want.node.is(VIDEO) {
            let wanted = playback.unwrap_or(DEFAULT_PLAYBACK);
            if wanted != existing.data.playback.unwrap_or(DEFAULT_PLAYBACK) {
                ops.push(
                    json!({ "kind": "setVideoPlayback", "args": { "nodeId": existing_id, "change": {
                        "start": wanted.start,
                        "speed": wanted.speed,
                        "end": wanted.end,
                    }}}),
                );
            }
        }
        // Only a `let` of the node's own can state its label, so only that one
        // removes it: an expression written inline says nothing about it.
        if *label != existing.data.label && (label.is_some() || want.target.is_some()) {
            ops.push(json!({ "kind": "setNodeLabel", "args": { "nodeId": existing_id, "label": label } }));
        }
        if let Some(name) = &want.name
            && existing.data.name.as_ref() != Some(name)
        {
            ops.push(
                json!({ "kind": "setNodeName", "args": { "nodeId": existing_id, "name": name } }),
            );
        }
        // Frame and zone data: a note, tint, zone items and the zone input's partner.
        let mut patch = serde_json::Map::new();
        if dispatch_changed {
            patch.insert("settings".to_owned(), json!(want.node.data.settings));
        }
        let wanted_paired = pair_of[i].map(|j| want_end(j).json());
        let existing_paired = existing.data.paired_output.as_ref().map(|p| json!(p));
        if wanted_paired != existing_paired {
            patch.insert(
                "pairedOutput".to_owned(),
                wanted_paired.clone().unwrap_or(Value::Null),
            );
        }
        if !items_same(items.as_deref(), existing.data.items.as_deref()) {
            patch.insert("items".to_owned(), json!(items));
        }
        // Text leaves out a type the links decide, and a group node's type
        // variables, so what a node without a stated one resolves to is what it has.
        let resolved = existing_descriptor
            .outputs
            .first()
            .map(|output| model.resolve_output_handle_type_at(&existing_id, &output.id, path));
        let stated = types
            .iter()
            .any(|(key, ty)| existing.data.types.get(key).copied().or(resolved) != Some(*ty));
        let groups = want.node.definition_ref().is_some();
        let removed = !groups && existing.data.types.keys().any(|k| !types.contains_key(k));
        if stated || removed {
            let mut wanted = if groups {
                existing.data.types.clone()
            } else {
                BTreeMap::new()
            };
            wanted.extend(types.clone());
            patch.insert("types".to_owned(), json!(wanted));
        }
        let case_count = |cases: Option<u32>| cases.unwrap_or(DEFAULT_CASES);
        if case_count(*cases) != case_count(existing.data.cases) {
            patch.insert("cases".to_owned(), json!(cases));
        }
        if want.node.is(CUSTOM_WGSL) || want.node.is(CUSTOM_COMPUTE) {
            let (wanted, had) = (&want.node.data, &existing.data);
            if *code != had.code {
                patch.insert("code".to_owned(), json!(code));
            }
            if module.as_deref().unwrap_or("") != had.module.as_deref().unwrap_or("") {
                patch.insert("module".to_owned(), json!(module));
            }
            let linked = existing_inputs.get(&existing_id);
            let sockets = merged_sockets(wanted, had, |id| {
                linked.is_some_and(|links| links.contains_key(id))
            });
            if had.sockets.as_ref() != Some(&sockets) {
                patch.insert("sockets".to_owned(), json!(sockets));
            }
        }
        if want.node.is(REPEAT_INPUT) {
            let max = zone_max_iterations(&want.node);
            if max != zone_max_iterations(existing) {
                patch.insert("maxIterations".to_owned(), json!(max));
            }
            let unroll = *unroll == Some(true);
            if unroll != (existing.data.unroll == Some(true)) {
                ops.push(json!({ "kind": "setZoneUnroll", "args": { "zoneId": existing_id, "unroll": unroll } }));
            }
        }
        for (key, wanted, had) in [
            ("hideLinks", hide_links, existing.data.hide_links),
            ("hideUnlinked", hide_unlinked, existing.data.hide_unlinked),
        ] {
            if let Some(wanted) = *wanted
                && wanted.then_some(true) != had
            {
                patch.insert(key.to_owned(), json!(wanted.then_some(true)));
            }
        }
        // Only a frame states them: on any other node they mean nothing, and are left.
        let frame = want.node.node_type == LAYOUT_FRAME;
        if frame && *note != existing.data.note {
            patch.insert("note".to_owned(), json!(note));
        }
        if frame && *tint != existing.data.tint {
            patch.insert("tint".to_owned(), json!(tint));
        }
        if !patch.is_empty() {
            ops.push(json!({ "kind": "updateNodeData", "args": { "nodeId": existing_id, "patch": patch } }));
            // Links from an output the node no longer has would name nothing.
            let outputs: HashSet<&str> = output_ids(&want.node.data).collect();
            let gone: HashSet<&str> = output_ids(&existing.data)
                .filter(|id| !outputs.contains(id))
                .collect();
            let dead: Vec<&str> = doc
                .edges()
                .iter()
                .filter(|e| e.source == existing_id && gone.contains(e.source_handle.as_str()))
                .map(|e| e.id.as_str())
                .collect();
            if !dead.is_empty() {
                ops.push(
                    json!({ "kind": "deleteNodes", "args": { "nodeIds": [], "edgeIds": dead } }),
                );
            }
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
                // With no default, an unlinked input reads as zero, so a zero is no value to write.
                let effective = |value: Option<&InputValue>, base: Option<InputValue>| {
                    value
                        .copied()
                        .filter(|v| Some(*v) != base && (base.is_some() || !v.is_zero()))
                };
                let wanted_value = effective(want.node.data.values.get(&handle), default);
                let existing_value = effective(
                    existing.data.values.get(&handle),
                    existing_descriptor.default_value(&handle).copied(),
                );
                // A Declare keeps the components its type doesn't have, which nothing reads.
                let unused = want.node.node_type == "declare"
                    && existing.data.types.get("declare").is_some_and(|ty| {
                        ["x", "y", "z", "w"]
                            .iter()
                            .position(|c| *c == handle)
                            .is_some_and(|at| at >= ty.components())
                    });
                if wanted_value != existing_value && !unused {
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
                // A constant the text writes inline, which only fed this input and isn't the one now
                // feeding it, is left behind by the replaced link: it goes with it. A Declare
                // a person named, labelled or shared stays.
                let fed_by: Vec<&str> = existing_inputs
                    .get(&set.target)
                    .and_then(|m| m.get(&set.socket))
                    .map(|v| v.iter().map(|(_, source, _)| source.as_str()).collect())
                    .unwrap_or_default();
                for old in fed_by {
                    let constant = shader_graph::graph::group_text::is_written_inline(doc, old);
                    let kept = matched.values().any(|id| id == old);
                    if constant && !kept && !replaced.iter().any(|id| id == old) {
                        commands.push(json!({ "kind": "deleteNodes", "args": { "nodeIds": [old], "edgeIds": [] } }));
                    }
                }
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

    // Frame membership: a node is in the frame its text puts it in.
    for (i, want) in wants.iter().enumerate() {
        let current = matched
            .get(&want.id)
            .and_then(|id| doc.node(id))
            .and_then(|n| n.frame.clone());
        let wanted = frame_of[i].map(want_end);
        let differs = match &wanted {
            Some(Endpoint::Id(frame)) => current.as_deref() != Some(frame.as_str()),
            Some(Endpoint::Ref(_)) => true,
            None => current.is_some(),
        };
        if !differs {
            continue;
        }
        let node = want_end(i);
        match wanted {
            Some(frame) => commands.push(json!({ "kind": "setNodesFrame", "args": {
                "nodeIds": [node.json()],
                "frameId": frame.json(),
            }})),
            None => commands.push(json!({ "kind": "removeFromFrame", "args": {
                "nodeIds": [node.json()],
            }})),
        }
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
    keep_nesting_links(model, doc, path, &mut commands);
    Ok(Planned { commands, report })
}

/// The place of a ramp's stop among its stops, in place of its id: the ids of two ramps
/// that read alike differ, and a link into one stop is a link into the stop at that place.
fn stop_place(node: &GraphNode, handle: &str) -> String {
    if node.is(COLOR_RAMP)
        && is_ramp_stop_id(handle)
        && let Some(place) = color_ramp_stops(&node.data)
            .iter()
            .position(|stop| stop.id == handle)
    {
        return format!("stop#{place}");
    }
    handle.to_owned()
}

/// What a node holds besides its inputs, as text to tell two nodes apart by.
fn held_of(node: &GraphNode) -> String {
    let data = &node.data;
    let curve = node
        .is("curve")
        .then(|| data.curve.clone().unwrap_or_else(linear_curve));
    let stops: Option<Vec<f64>> = node
        .is(COLOR_RAMP)
        .then(|| color_ramp_stops(data).iter().map(|s| s.position).collect());
    let playback = node
        .is(VIDEO)
        .then(|| data.playback.unwrap_or(DEFAULT_PLAYBACK));
    format!("{curve:?}|{stops:?}|{:?}|{playback:?}", data.asset)
}

/// The id each stop of `wanted` has once it is set on a ramp with the stops `had`: that of
/// the stop at the same position, else that of the next stop left over, else a new one.
fn kept_stop_ids(wanted: &[RampStop], had: &[RampStop]) -> Vec<String> {
    let mut ids: Vec<Option<String>> = vec![None; wanted.len()];
    let mut taken = vec![false; had.len()];
    for (stop, id) in wanted.iter().zip(&mut ids) {
        if let Some(k) = (0..had.len()).find(|&k| !taken[k] && had[k].position == stop.position) {
            taken[k] = true;
            *id = Some(had[k].id.clone());
        }
    }
    let mut left = (0..had.len()).filter(|&k| !taken[k]);
    for id in ids.iter_mut().filter(|id| id.is_none()) {
        if let Some(k) = left.next() {
            *id = Some(had[k].id.clone());
        }
    }
    // A new stop never takes the id of one that goes, which would keep its link and colour.
    let mut used: HashSet<String> = had.iter().map(|s| s.id.clone()).collect();
    let mut next = 0;
    ids.into_iter()
        .map(|id| {
            id.unwrap_or_else(|| {
                loop {
                    let fresh = format!("stop-{next}");
                    next += 1;
                    if used.insert(fresh.clone()) {
                        break fresh;
                    }
                }
            })
        })
        .collect()
}

/// A compute zone's `from` link only nests it in the zone the link comes from, and a text
/// nests a zone by its block, so it doesn't write the link. A deletion of such a link
/// that leaves the zone where it was is dropped: the text says the same without it, and
/// applying a text must not change what it states.
fn keep_nesting_links(
    model: &GraphModel,
    doc: &GraphDocument,
    path: &[String],
    commands: &mut Vec<Value>,
) {
    let nesting: HashMap<&str, &GraphNode> = doc
        .edges()
        .iter()
        .filter(|e| e.target_handle == COMPUTE_FROM_HANDLE)
        .filter_map(|e| {
            Some((
                e.id.as_str(),
                doc.node(&e.target).filter(|n| n.is(COMPUTE_INPUT))?,
            ))
        })
        .collect();
    let doomed = |command: &Value| -> Vec<String> {
        if command["kind"] != "deleteNodes" {
            return Vec::new();
        }
        command["args"]["edgeIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|id| nesting.contains_key(id))
            .map(str::to_owned)
            .collect()
    };
    let links: Vec<String> = commands.iter().flat_map(doomed).collect();
    if links.is_empty() {
        return;
    }
    let Ok(ops) = serde_json::from_value::<Vec<BatchOp>>(Value::Array(commands.clone())) else {
        return;
    };
    let mut probe = model.clone();
    if probe.apply(&Command::Batch { ops, dry_run: None }).is_err() {
        return;
    }
    let key = model.definition_ref_at(path);
    let Some(after) = probe.project().document(&key) else {
        return;
    };
    let (before_zones, after_zones) = (model.zone_analysis(doc), probe.zone_analysis(after));
    let parent = |zones: &shader_graph::zones::ZoneAnalysis, id: &str| {
        zones.zones.get(id).map(|zone| zone.parent.clone())
    };
    let moved = |link: &String| {
        let zin = &nesting[link.as_str()].id;
        parent(&before_zones, zin) != parent(&after_zones, zin)
    };
    let keep: HashSet<&String> = links.iter().filter(|link| !moved(link)).collect();
    for command in commands.iter_mut() {
        if command["kind"] == "deleteNodes"
            && let Some(ids) = command["args"]["edgeIds"].as_array_mut()
        {
            ids.retain(|id| {
                id.as_str()
                    .is_none_or(|id| !keep.iter().any(|k| k.as_str() == id))
            });
        }
    }
    commands.retain(|c| {
        !(c["kind"] == "deleteNodes"
            && c["args"]["nodeIds"].as_array().is_some_and(Vec::is_empty)
            && c["args"]["edgeIds"].as_array().is_some_and(Vec::is_empty))
    });
}

/// Gives the zone items a text describes the ids of the document's items they
/// match. A text doesn't carry item ids, so each described zone output is matched
/// to an unclaimed output of the document with the same item labels, in order,
/// preferring one whose input reads the same existing nodes; its items take that
/// output's ids. A node a `let` replaces is matched whatever its items: those with a
/// label it has take that item's id, and the others the ids left, in order, as items
/// renamed.
fn align_zone_items(doc: &GraphDocument, graph: &mut EditGraph) {
    let targets: HashMap<&str, &GraphNode> = graph
        .lets
        .iter()
        .filter_map(|let_| match &let_.head {
            Some(Link::Node { node, .. }) => {
                Some((node.as_str(), doc.node(let_.target.as_deref()?)?))
            }
            _ => None,
        })
        .collect();
    let mut used: HashSet<String> = HashSet::new();
    let mut renames: HashMap<String, String> = HashMap::new();
    let raw_outputs: Vec<&GraphNode> = graph
        .raw
        .nodes
        .iter()
        .filter(|n| {
            (is_zone_output(&n.node_type)
                || n.node_type == RENDER_TEXTURE
                || n.node_type == CUSTOM_COMPUTE)
                && n.data.items.is_some()
        })
        .collect();
    for node in raw_outputs {
        let items = node.data.items.as_deref().unwrap_or_default();
        if let Some(target) = targets
            .get(node.id.as_str())
            .filter(|t| t.node_type == node.node_type)
        {
            used.insert(target.id.clone());
            let had = target.data.items.as_deref().unwrap_or_default();
            let labelled = |items: &[ZoneItem], label: &str| items.iter().any(|i| i.label == label);
            let mut left = had.iter().filter(|old| !labelled(items, &old.label));
            for item in items {
                let same = had.iter().find(|old| old.label == item.label);
                if let Some(old) = same.or_else(|| left.next()) {
                    renames.insert(item.id.clone(), old.id.clone());
                }
            }
            continue;
        }
        let wanted_feeds = graph
            .raw
            .nodes
            .iter()
            .find(|n| n.data.paired_output.as_deref() == Some(node.id.as_str()))
            .map(|input| {
                let sources: Vec<(&GraphNode, &str)> = graph
                    .raw
                    .edges
                    .iter()
                    .filter(|e| e.target == input.id)
                    .filter_map(|e| {
                        graph
                            .raw
                            .nodes
                            .iter()
                            .find(|n| n.id == e.source)
                            .or_else(|| doc.node(&e.source))
                            .map(|n| (n, e.source_handle.as_str()))
                    })
                    .collect();
                feed_fingerprint(&sources)
            })
            .unwrap_or_default();
        let same_items = |e: &GraphNode| {
            e.node_type == node.node_type
                && !used.contains(&e.id)
                && e.data.items.as_ref().is_some_and(|existing| {
                    existing.len() == items.len()
                        && existing.iter().zip(items).all(|(a, b)| a.label == b.label)
                })
        };
        let feeds_of = |e: &GraphNode| -> Vec<String> {
            let sources: Vec<(&GraphNode, &str)> = doc
                .nodes()
                .iter()
                .find(|d| d.data.paired_output.as_deref() == Some(e.id.as_str()))
                .map(|input| {
                    doc.edges_into(&input.id)
                        .filter_map(|edge| {
                            doc.node(&edge.source)
                                .map(|n| (n, edge.source_handle.as_str()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            feed_fingerprint(&sources)
        };
        let candidates: Vec<&GraphNode> = doc.nodes().iter().filter(|e| same_items(e)).collect();
        let Some(found) = candidates
            .iter()
            .find(|e| feeds_of(e) == wanted_feeds)
            .or(candidates.first())
            .copied()
        else {
            continue;
        };
        used.insert(found.id.clone());
        for (wanted, existing) in items.iter().zip(found.data.items.iter().flatten()) {
            renames.insert(wanted.id.clone(), existing.id.clone());
        }
    }
    if renames.is_empty() {
        return;
    }
    for node in &mut graph.raw.nodes {
        if let Some(items) = node.data.items.as_mut() {
            for item in items {
                if let Some(id) = renames.get(&item.id) {
                    item.id = id.clone();
                }
            }
        }
        if let Some(domain) = node.data.settings.get_mut(DOMAIN_SETTING)
            && let Some(id) = renames.get(domain)
        {
            *domain = id.clone();
        }
        let values = std::mem::take(&mut node.data.values);
        node.data.values = values
            .into_iter()
            .map(|(key, value)| (renamed_handle(&key, &renames), value))
            .collect();
    }
    for edge in &mut graph.raw.edges {
        edge.source_handle = renamed_handle(&edge.source_handle, &renames);
        edge.target_handle = renamed_handle(&edge.target_handle, &renames);
    }
}

/// What feeds a zone's input, as each source's type, handle and literal values, so
/// zones with the same labels pair with the zone they were written from.
fn feed_fingerprint(sources: &[(&GraphNode, &str)]) -> Vec<String> {
    let mut out: Vec<String> = sources
        .iter()
        .map(|(node, handle)| {
            let mut values: Vec<String> = node
                .data
                .values
                .iter()
                .map(|(key, value)| format!("{key}={value:?}"))
                .collect();
            values.sort();
            format!("{}|{handle}|{values:?}", node.node_type)
        })
        .collect();
    out.sort();
    out
}

/// A handle with its item id renamed: an item's own handle, or a `scale:` or `like:`
/// handle that names the item it sizes by.
fn renamed_handle(handle: &str, renames: &HashMap<String, String>) -> String {
    if let Some(id) = renames.get(handle) {
        return id.clone();
    }
    match handle.split_once(':') {
        Some((prefix, item)) => match renames.get(item) {
            Some(id) => format!("{prefix}:{id}"),
            None => handle.to_owned(),
        },
        None => handle.to_owned(),
    }
}

/// The outputs a node's own data lists: its items, or a custom code node's sockets.
fn output_ids(data: &NodeData) -> impl Iterator<Item = &str> {
    let items = data.items.iter().flatten().map(|item| item.id.as_str());
    let sockets = data.sockets.iter().flat_map(|s| &s.outputs);
    items.chain(sockets.map(|socket| socket.id.as_str()))
}

/// The sockets of an existing custom code node once it has those its text gives. The
/// text names neither an unlinked input nor an input's type, so such an input stays,
/// and an input keeps its type while its value converts to it.
fn merged_sockets(
    wanted: &NodeData,
    existing: &NodeData,
    linked: impl Fn(&str) -> bool,
) -> CustomSockets {
    let wanted = wanted.sockets.clone().unwrap_or_default();
    let had = existing.sockets.clone().unwrap_or_default();
    let mut inputs: Vec<HandleDef> = had
        .inputs
        .iter()
        .filter_map(
            |old| match wanted.inputs.iter().find(|w| w.label == old.label) {
                Some(new) if is_connection_compatible(new.ty, old.ty) => Some(old.clone()),
                Some(new) => Some(HandleDef {
                    ty: new.ty,
                    ..old.clone()
                }),
                None => (!linked(&old.id)).then(|| old.clone()),
            },
        )
        .collect();
    for new in wanted.inputs {
        if inputs.iter().all(|old| old.label != new.label) {
            inputs.push(new);
        }
    }
    let outputs = wanted
        .outputs
        .into_iter()
        .map(
            |new| match had.outputs.iter().find(|h| h.label == new.label) {
                Some(old) => HandleDef {
                    ty: new.ty,
                    ..old.clone()
                },
                None => new,
            },
        )
        .collect();
    CustomSockets { inputs, outputs }
}

/// Whether two zones' items are the same. An item whose type the document infers
/// is the type the text prints, so it matches any type.
fn items_same(wanted: Option<&[ZoneItem]>, existing: Option<&[ZoneItem]>) -> bool {
    match (wanted, existing) {
        (None, None) => true,
        (Some(wanted), Some(existing)) => {
            wanted.len() == existing.len()
                && wanted.iter().zip(existing).all(|(w, e)| {
                    w.id == e.id
                        && w.label == e.label
                        && render_item_format(w) == render_item_format(e)
                        && w.size == e.size
                        && w.buffer == e.buffer
                        && (w.ty == e.ty || matches!(e.ty, HandleType::Inferred))
                })
        }
        _ => false,
    }
}

/// The output a link really comes from. An unlabelled reroute only passes its
/// input on, and the text never names it, so a link through one matches a text
/// that reads its source directly.
fn origin(doc: &GraphDocument, edge: &GraphEdge) -> (String, String) {
    let mut current = edge;
    for _ in 0..doc.nodes().len() {
        let Some(node) = doc.node(&current.source) else {
            break;
        };
        if !(node.is(REROUTE) && node.data.label.is_none()) {
            break;
        }
        let Some(upstream) = doc.edges_into(&node.id).next() else {
            break;
        };
        current = upstream;
    }
    (current.source.clone(), current.source_handle.clone())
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
            let mut list = srcs
                .iter()
                .map(|s| match s {
                    Src::Existing { node, handle } => Some((node.clone(), handle.clone())),
                    Src::Want { node, handle } => {
                        matched.get(node).map(|m| (m.clone(), handle.clone()))
                    }
                })
                .collect::<Option<Vec<_>>>()?;
            // Matched in the order the document keeps its links, which is sorted here too.
            list.sort();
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
