//! Zones: a pair of nodes that bound a region of the graph. The output
//! node owns the item list (`data.items`); the input node points at its
//! partner with `data.paired_output`. Item handle ids are shared by both.
//!
//! A repeat zone loops within one pixel's computation:
//!
//! ```text
//! Repeat Input  -- inputs:  iterations, initial value of every state item
//!               \- outputs: iteration index, current value of every item
//! Repeat Output -- inputs:  next value of every item
//!               \- outputs: final value of every item
//! ```
//!
//! A simulation zone steps once per frame, its state kept per pixel between
//! frames. A passes zone steps like one, as many times as it's told within
//! a frame, its items kept in textures between iterations.
//!
//! Which nodes are *inside* a zone is derived from the links, never stored:
//! anything downstream of the zone's input is computed in it.
//!
//! A simulation's and a passes zone's items may be textures: WGSL can't
//! carry one through a loop, but a texture of the previous step is kept.

use rustc_hash::{FxHashMap, FxHashSet};
use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::Hash;

use crate::graph::{GraphDocument, GraphEdge, GraphNode, GraphProject};
use crate::passes::{ItemSizeMode, item_size_handles, size_inputs};
use crate::types::{
    HandleType, NodeCategory, NodeData, NodeDescriptor, NodeInputDef, NodeOutputDef, TypeVariable,
    WgslType, ZoneItem, bound_type,
};

pub const REPEAT_INPUT: &str = "repeat-input";
pub const REPEAT_OUTPUT: &str = "repeat-output";
pub const SIMULATION_INPUT: &str = "simulation-input";
pub const SIMULATION_OUTPUT: &str = "simulation-output";
pub const PASS_REPEAT_INPUT: &str = "pass-repeat-input";
pub const PASS_REPEAT_OUTPUT: &str = "pass-repeat-output";

/// Repeat Input's iteration count input.
pub const ITERATIONS_HANDLE: &str = "iterations";
/// Repeat Input's current-iteration-index output.
pub const ITERATION_HANDLE: &str = "iteration";
/// Simulation Input's output: seconds since the previous frame's step.
pub const DELTA_TIME_HANDLE: &str = "delta-time";
/// Simulation Output's input: keep the previous frame's state.
pub const SKIP_HANDLE: &str = "skip";
/// Virtual handle: dropping a link on it creates a new state item.
pub const NEW_ITEM_HANDLE: &str = "__new_item__";
pub const DEFAULT_ITERATIONS: i32 = 1;
pub const DEFAULT_MAX_ITERATIONS: u32 = 1024;
pub use crate::graph::{MAX_ITERATIONS, MAX_PASS_ITERATIONS};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ZoneKind {
    Repeat,
    Simulation,
    /// Repeats passes, not a pixel's computation: stepped like a simulation,
    /// as many times as it's told within one frame, its items kept in
    /// textures between iterations.
    Passes,
}

impl ZoneKind {
    /// The kind's name in the TypeScript model and the saved format.
    pub fn id(self) -> &'static str {
        match self {
            ZoneKind::Repeat => "repeat",
            ZoneKind::Simulation => "simulation",
            ZoneKind::Passes => "passes",
        }
    }

    pub fn boundaries(self) -> (&'static str, &'static str) {
        match self {
            ZoneKind::Repeat => (REPEAT_INPUT, REPEAT_OUTPUT),
            ZoneKind::Simulation => (SIMULATION_INPUT, SIMULATION_OUTPUT),
            ZoneKind::Passes => (PASS_REPEAT_INPUT, PASS_REPEAT_OUTPUT),
        }
    }
}

pub fn is_zone_node_type(ty: &str) -> bool {
    zone_kind_of(ty).is_some()
}

/// The kind of zone a node type bounds, if it's a zone node.
pub fn zone_kind_of(ty: &str) -> Option<ZoneKind> {
    match ty {
        REPEAT_INPUT | REPEAT_OUTPUT => Some(ZoneKind::Repeat),
        SIMULATION_INPUT | SIMULATION_OUTPUT => Some(ZoneKind::Simulation),
        PASS_REPEAT_INPUT | PASS_REPEAT_OUTPUT => Some(ZoneKind::Passes),
        _ => None,
    }
}

pub fn is_zone_input(ty: &str) -> bool {
    ty == REPEAT_INPUT || ty == SIMULATION_INPUT || ty == PASS_REPEAT_INPUT
}

pub fn is_zone_output(ty: &str) -> bool {
    ty == REPEAT_OUTPUT || ty == SIMULATION_OUTPUT || ty == PASS_REPEAT_OUTPUT
}

/// The id of the zone output a zone input is paired with.
pub fn paired_output_id(node: &GraphNode) -> Option<&str> {
    if is_zone_input(&node.node_type) {
        node.data.paired_output.as_deref()
    } else {
        None
    }
}

/// The zone input paired with the zone output `output_id`, among `nodes`.
pub fn paired_input<'a>(nodes: &'a [GraphNode], output_id: &str) -> Option<&'a GraphNode> {
    nodes
        .iter()
        .find(|n| is_zone_input(&n.node_type) && n.data.paired_output.as_deref() == Some(output_id))
}

/// Whether a zone keeps its items in textures: a repeat zone's live in one pixel's computation.
pub fn keeps_textures(kind: Option<ZoneKind>) -> bool {
    matches!(kind, Some(ZoneKind::Simulation | ZoneKind::Passes))
}

/// Whether a zone of `kind` can carry `item`: a repeat zone's items are never textures.
pub fn carries_item(kind: Option<ZoneKind>, item: &ZoneItem) -> bool {
    keeps_textures(kind) || item.ty.fixed().is_none_or(|t| !t.is_texture())
}

/// The state items declared on a zone output node. A repeat zone has none
/// of a texture's: those a file gives it are left out.
pub fn zone_items(output: Option<&GraphNode>) -> Vec<ZoneItem> {
    let kind = output.and_then(|n| zone_kind_of(&n.node_type));
    let items = output
        .and_then(|n| n.data.items.clone())
        .unwrap_or_default();
    items
        .into_iter()
        .filter(|i| carries_item(kind, i))
        .collect()
}

/// The boundary node holding a zone's item size inputs: a passes zone's
/// output, so sizes can read the zone's own iteration, else its input.
pub fn size_node_of<'a, T>(kind: ZoneKind, input: &'a T, output: &'a T) -> &'a T {
    match kind {
        ZoneKind::Passes => output,
        _ => input,
    }
}

/// The safety cap applied to a zone's iteration count.
pub fn zone_max_iterations(input: &GraphNode) -> u32 {
    if input.is(PASS_REPEAT_INPUT) {
        return MAX_PASS_ITERATIONS;
    }
    input
        .data
        .max_iterations
        .unwrap_or(DEFAULT_MAX_ITERATIONS)
        .min(MAX_ITERATIONS)
}

pub fn is_inferred_item(item: &ZoneItem) -> bool {
    item.ty.is_inferred()
}

/// The family of an inferred item's sockets, in the `types` of both zone
/// nodes: the zone input's takes the type of the item's initial value, the
/// zone output's is forced to it.
pub fn inferred_item_family(item_id: &str) -> String {
    format!("inferred:{item_id}")
}

/// An item's input: a variable's items share its family, which takes the type
/// it's bound to; an inferred item's is in a family of its own. A texture
/// item's values are colours, computed per pixel like any other.
fn item_input(item: &ZoneItem, variables: &[TypeVariable]) -> NodeInputDef {
    let (id, label) = (item.id.clone(), item.label.clone());
    match &item.ty {
        HandleType::Fixed(t) => NodeInputDef::new(id, label, &[t.value_type()]),
        HandleType::Inferred { .. } => {
            NodeInputDef::new(id.clone(), label, &WgslType::ALL).family(inferred_item_family(&id))
        }
        HandleType::Variable { variable } => {
            let types = variables
                .iter()
                .find(|v| &v.id == variable)
                .map_or_else(|| vec![WgslType::F32], |v| v.types.clone());
            let mut input = NodeInputDef::new(id, label, &types);
            input.family = Some(variable.clone());
            input
        }
    }
}

fn item_output(item: &ZoneItem, variables: &[TypeVariable]) -> NodeOutputDef {
    NodeOutputDef::new(
        item.id.clone(),
        item.label.clone(),
        bound_type(&item.ty, variables, &BTreeMap::new()).unwrap_or(WgslType::F32),
    )
}

fn base(ty: &str, label: &str) -> NodeDescriptor {
    let mut d = NodeDescriptor::new(ty, label, NodeCategory::Zone)
        .hidden()
        .static_outputs();
    d.wgsl = std::sync::Arc::new(|_| Vec::new());
    d
}

/// The descriptor of a zone node. `variables`: the type variables of the
/// document the zone is in.
pub fn build_zone_descriptor(
    node: &GraphNode,
    project: &GraphProject,
    variables: &[TypeVariable],
) -> NodeDescriptor {
    let output_node = || paired_output_id(node).and_then(|id| project.resolve_node(id));
    match node.node_type.as_str() {
        REPEAT_INPUT => {
            let items = zone_items(output_node());
            let mut inputs = vec![NodeInputDef::new(
                ITERATIONS_HANDLE,
                "Iterations",
                &[WgslType::I32],
            )];
            inputs.extend(items.iter().map(|i| item_input(i, variables)));
            let mut outputs = vec![NodeOutputDef::new(
                ITERATION_HANDLE,
                "Iteration",
                WgslType::I32,
            )];
            outputs.extend(items.iter().map(|i| item_output(i, variables)));
            let mut data = NodeData::with_values([(ITERATIONS_HANDLE, DEFAULT_ITERATIONS)]);
            data.max_iterations = Some(DEFAULT_MAX_ITERATIONS);
            base(REPEAT_INPUT, "Repeat Input")
                .inputs(inputs)
                .outputs(outputs)
                .defaults(data)
        }
        SIMULATION_INPUT => {
            let items = zone_items(output_node());
            let mut outputs = vec![NodeOutputDef::new(
                DELTA_TIME_HANDLE,
                "Delta Time",
                WgslType::F32,
            )];
            outputs.extend(items.iter().map(|i| item_output(i, variables)));
            let mut inputs: Vec<NodeInputDef> =
                items.iter().map(|i| item_input(i, variables)).collect();
            for item in &items {
                let mode = ItemSizeMode::parse(item.size.as_deref());
                inputs.extend(size_inputs(
                    &item_size_handles(&item.id),
                    mode,
                    Some(&item.label),
                ));
            }
            base(SIMULATION_INPUT, "Simulation Input")
                .inputs(inputs)
                .outputs(outputs)
        }
        SIMULATION_OUTPUT => {
            let items = zone_items(Some(node));
            let mut inputs = vec![NodeInputDef::new(SKIP_HANDLE, "Skip", &[WgslType::Bool])];
            inputs.extend(items.iter().map(|i| item_input(i, variables)));
            let mut data = NodeData::with_values([(SKIP_HANDLE, false)]);
            data.items = Some(Vec::new());
            base(SIMULATION_OUTPUT, "Simulation Output")
                .inputs(inputs)
                .outputs(items.iter().map(|i| item_output(i, variables)).collect())
                .defaults(data)
        }
        PASS_REPEAT_INPUT => {
            let items = zone_items(output_node());
            let mut iterations =
                NodeInputDef::new(ITERATIONS_HANDLE, "Iterations", &[WgslType::I32]);
            iterations.frame = true;
            let mut inputs = vec![iterations];
            inputs.extend(items.iter().map(|i| item_input(i, variables)));
            let mut outputs = vec![NodeOutputDef::new(
                ITERATION_HANDLE,
                "Iteration",
                WgslType::I32,
            )];
            outputs.extend(items.iter().map(|i| item_output(i, variables)));
            let data = NodeData::with_values([(ITERATIONS_HANDLE, DEFAULT_ITERATIONS)]);
            base(PASS_REPEAT_INPUT, "Repeat Passes Input")
                .inputs(inputs)
                .outputs(outputs)
                .defaults(data)
        }
        PASS_REPEAT_OUTPUT => {
            // Here and not on the input, so an item can be sized by the iteration it's written in.
            let items = zone_items(Some(node));
            let mut inputs: Vec<NodeInputDef> =
                items.iter().map(|i| item_input(i, variables)).collect();
            for item in &items {
                let mode = ItemSizeMode::parse(item.size.as_deref());
                inputs.extend(size_inputs(
                    &item_size_handles(&item.id),
                    mode,
                    Some(&item.label),
                ));
            }
            let data = NodeData {
                items: Some(Vec::new()),
                ..Default::default()
            };
            base(PASS_REPEAT_OUTPUT, "Repeat Passes Output")
                .inputs(inputs)
                .outputs(items.iter().map(|i| item_output(i, variables)).collect())
                .defaults(data)
        }
        _ => {
            let items = zone_items(Some(node));
            let data = NodeData {
                items: Some(Vec::new()),
                ..Default::default()
            };
            base(REPEAT_OUTPUT, "Repeat Output")
                .inputs(items.iter().map(|i| item_input(i, variables)).collect())
                .outputs(items.iter().map(|i| item_output(i, variables)).collect())
                .defaults(data)
        }
    }
}

// ── Analysis ─────────────────────────────────────────────────────────────────

/// Nodes that can never live inside a zone: the document's sinks, and a
/// simulation's start, which a loop or another frame's step can't run.
fn root_only(node: &GraphNode, simulating: &FxHashSet<String>) -> bool {
    matches!(
        node.node_type.as_str(),
        "frag-output" | "group-output" | SIMULATION_INPUT
    ) || node
        .definition_ref()
        .is_some_and(|r| simulating.contains(r))
}

const SIMULATION_REASON: &str = "A simulation steps once a frame, so it can't be inside a zone.";
const REPEAT_REASON: &str =
    "A repeat zone runs inside one pass, for each pixel: it can't repeat whole passes.";

/// A map that iterates in insertion order, as TS's `Map` does: what reaches
/// output (zones in document order) must not depend on key order.
#[derive(Clone, Debug)]
pub struct OrderedMap<V> {
    entries: Vec<(String, V)>,
    index: FxHashMap<String, usize>,
}

impl<V> Default for OrderedMap<V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            index: FxHashMap::default(),
        }
    }
}

impl<V> OrderedMap<V> {
    /// Replaces the value under `key`, keeping its place if it had one.
    pub fn insert(&mut self, key: String, value: V) {
        match self.index.get(&key) {
            Some(&i) => self.entries[i].1 = value,
            None => {
                self.index.insert(key.clone(), self.entries.len());
                self.entries.push((key, value));
            }
        }
    }

    pub fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        String: Borrow<Q>,
        Q: ?Sized + Hash + Eq,
    {
        self.index.get(key).map(|&i| &self.entries[i].1)
    }

    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        String: Borrow<Q>,
        Q: ?Sized + Hash + Eq,
    {
        let i = *self.index.get(key)?;
        Some(&mut self.entries[i].1)
    }

    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        String: Borrow<Q>,
        Q: ?Sized + Hash + Eq,
    {
        self.index.contains_key(key)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.entries.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|(_, v)| v)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.entries.iter().map(|(k, v)| (k, v))
    }
}

/// A set that iterates in insertion order; see `OrderedMap`.
#[derive(Clone, Debug, Default)]
pub struct OrderedSet(OrderedMap<()>);

impl OrderedSet {
    pub fn insert(&mut self, key: String) {
        self.0.insert(key, ());
    }

    pub fn contains<Q>(&self, key: &Q) -> bool
    where
        String: Borrow<Q>,
        Q: ?Sized + Hash + Eq,
    {
        self.0.contains_key(key)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }
}

#[derive(Clone, Debug, Default)]
pub struct ZoneOptions {
    /// Group nodes computing a simulation zone, themselves or through groups
    /// they nest: they can't be in a zone either.
    pub simulating: FxHashSet<String>,
    /// Group nodes computing a passes zone, themselves or through groups
    /// they nest: they can't be in a repeat zone, which is one pixel's computation.
    pub looping: FxHashSet<String>,
}

/// The zones of a document of `project`, analysed again only when what the
/// analysis reads changed: its nodes' ids, types, pairings and group refs, its
/// links, and `options`. Moves and value edits keep it.
pub fn cached_zone_analysis(
    project: &GraphProject,
    doc: &GraphDocument,
    options: &ZoneOptions,
) -> std::sync::Arc<ZoneAnalysis> {
    let fingerprint = zone_fingerprint(doc, options);
    let key = std::ptr::from_ref(doc) as usize;
    let cache = &project.handles.zones;
    if let Some((known, analysis)) = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
        && *known == fingerprint
    {
        return analysis.clone();
    }
    let analysis = std::sync::Arc::new(analyze_zones(doc.nodes(), doc.edges(), options));
    let mut cache = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Documents move in memory when definitions are added or replaced, which
    // leaves entries under addresses no document has.
    if cache.len() > 2 * project.definitions.len() + 8 {
        let live: rustc_hash::FxHashSet<usize> = project
            .definitions
            .values()
            .map(|doc| std::ptr::from_ref(doc) as usize)
            .collect();
        cache.retain(|key, _| live.contains(key));
    }
    cache.insert(key, (fingerprint, analysis.clone()));
    analysis
}

fn zone_fingerprint(doc: &GraphDocument, options: &ZoneOptions) -> u128 {
    let mut hasher = xxhash_rust::xxh3::Xxh3::new();
    let mut text = |s: &str| {
        hasher.update(&(s.len() as u64).to_le_bytes());
        hasher.update(s.as_bytes());
    };
    for set in [&options.simulating, &options.looping] {
        let mut sorted: Vec<&str> = set.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        text("|set");
        for s in sorted {
            text(s);
        }
    }
    text("|nodes");
    for node in doc.nodes() {
        text(&node.id);
        text(&node.node_type);
        text(node.data.paired_output.as_deref().unwrap_or("\0"));
        text(node.definition_ref().unwrap_or("\0"));
    }
    text("|edges");
    for edge in doc.edges() {
        text(&edge.id);
        text(&edge.source);
        text(&edge.source_handle);
        text(&edge.target);
        text(&edge.target_handle);
    }
    hasher.digest128()
}

/// What a project's zones need to know about the groups nesting them.
pub fn zone_options(project: &GraphProject) -> ZoneOptions {
    // One pass over every node of every definition, for both kinds.
    let mut simulating = FxHashSet::default();
    let mut looping = FxHashSet::default();
    for (key, doc) in &project.definitions {
        let (mut sim, mut pass) = (false, false);
        for node in doc.nodes() {
            sim |= node.is(SIMULATION_INPUT);
            pass |= node.is(PASS_REPEAT_INPUT);
        }
        if sim {
            simulating.insert(key.clone());
        }
        if pass {
            looping.insert(key.clone());
        }
    }
    ZoneOptions {
        simulating: holding_through_groups(project, simulating),
        looping: holding_through_groups(project, looping),
    }
}

/// `holding` with the definitions that nest one of them, through any depth of groups.
fn holding_through_groups(
    project: &GraphProject,
    mut holding: FxHashSet<String>,
) -> FxHashSet<String> {
    while !holding.is_empty() {
        let before = holding.len();
        for (key, doc) in &project.definitions {
            if !holding.contains(key) && doc.group_refs().any(|r| holding.contains(r)) {
                holding.insert(key.clone());
            }
        }
        if holding.len() == before {
            break;
        }
    }
    holding
}

#[derive(Clone, Debug)]
pub struct Zone {
    /// The zone's id: its input node's id.
    pub id: String,
    pub kind: ZoneKind,
    pub input_id: String,
    pub output_id: String,
    /// Id of the directly enclosing zone, or `None` at the document's top level.
    pub parent: Option<String>,
    /// 0 for top-level zones.
    pub depth: usize,
    /// Every node inside the zone (nested zones included), boundaries excluded.
    pub members: OrderedSet,
}

#[derive(Clone, Debug, Default)]
pub struct ZoneAnalysis {
    /// In document order of the zones' input nodes.
    pub zones: OrderedMap<Zone>,
    /// Zone id of every paired zone input / output node.
    pub zone_of_boundary: FxHashMap<String, String>,
    /// Innermost zone containing each node. Boundary nodes map to their own zone.
    pub node_zone: FxHashMap<String, Option<String>>,
    /// Links breaking zone rules: drawn red, treated as disconnected by codegen.
    pub invalid_edges: FxHashSet<String>,
    /// Why some of them do, by link, when it's a nesting rule, in document order of the links.
    pub reasons: OrderedMap<&'static str>,
    /// Zone nodes missing their partner.
    pub unpaired: FxHashSet<String>,
}

impl ZoneAnalysis {
    pub fn zone_of(&self, node: &str) -> Option<&Zone> {
        self.zones.get(self.zone_of_boundary.get(node)?)
    }
}

/// Whether a link `source -> target` would close a cycle, accounting for the
/// implicit zone input -> zone output dependency of every zone.
pub fn would_create_cycle(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    source: &str,
    target: &str,
) -> bool {
    if source == target {
        return true;
    }
    let mut adjacency: FxHashMap<&str, Vec<&str>> = FxHashMap::default();
    for e in edges {
        adjacency.entry(&e.source).or_default().push(&e.target);
    }
    let outputs: FxHashSet<&str> = nodes
        .iter()
        .filter(|n| is_zone_output(&n.node_type))
        .map(|n| n.id.as_str())
        .collect();
    for n in nodes {
        if let Some(out) = paired_output_id(n).filter(|o| outputs.contains(o)) {
            adjacency.entry(&n.id).or_default().push(out);
        }
    }
    let mut seen = FxHashSet::from_iter([target]);
    let mut stack = vec![target];
    while let Some(current) = stack.pop() {
        if current == source {
            return true;
        }
        for next in adjacency.get(current).into_iter().flatten() {
            if seen.insert(next) {
                stack.push(next);
            }
        }
    }
    false
}

/// Topological order of `ids`; nodes caught in a cycle are appended last.
fn topo_order(ids: &[&str], edges: &[(&str, &str)]) -> Vec<String> {
    let mut in_degree: FxHashMap<&str, usize> = ids.iter().map(|id| (*id, 0)).collect();
    let mut adjacency: FxHashMap<&str, Vec<&str>> = FxHashMap::default();
    for (s, t) in edges {
        if !in_degree.contains_key(s) || !in_degree.contains_key(t) {
            continue;
        }
        adjacency.entry(s).or_default().push(t);
        *in_degree.get_mut(t).expect("checked") += 1;
    }
    let mut queue: std::collections::VecDeque<&str> = ids
        .iter()
        .copied()
        .filter(|id| in_degree[id] == 0)
        .collect();
    let mut order: Vec<String> = Vec::new();
    while let Some(id) = queue.pop_front() {
        order.push(id.to_owned());
        for next in adjacency.get(id).into_iter().flatten() {
            let d = in_degree.get_mut(next).expect("known");
            *d -= 1;
            if *d == 0 {
                queue.push_back(next);
            }
        }
    }
    let placed: FxHashSet<&str> = order.iter().map(String::as_str).collect();
    let rest: Vec<String> = ids
        .iter()
        .filter(|id| !placed.contains(**id))
        .map(|id| (*id).to_owned())
        .collect();
    order.extend(rest);
    order
}

/// Work out zone membership, nesting and invalid links for one document,
/// following these rules:
///
/// - "inside" flags propagate forward along links: a zone input sets its
///   zone's flag; a zone output inherits its input's flags (implicit link),
///   clears its own zone and marks downstream nodes as "after" the zone.
/// - A node can't be both inside and after the same zone, nor inside two
///   unrelated zones, and sinks are always outside, as are simulation zones:
///   the incoming links causing such conflicts are invalid, and the analysis
///   is re-run until it is stable.
/// - Remaining links may only stay in a zone or enter a nested one, never leave.
pub fn analyze_zones(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    options: &ZoneOptions,
) -> ZoneAnalysis {
    let node_by_id: FxHashMap<&str, &GraphNode> =
        nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut zones: OrderedMap<Zone> = OrderedMap::default();
    let mut zone_of_boundary: FxHashMap<String, String> = FxHashMap::default();
    let mut unpaired: FxHashSet<String> = FxHashSet::default();
    let mut refused: FxHashMap<String, &'static str> = FxHashMap::default();

    // 1. Pair boundary nodes.
    let mut claimed: FxHashSet<String> = FxHashSet::default();
    for node in nodes {
        if !is_zone_input(&node.node_type) {
            continue;
        }
        let kind = zone_kind_of(&node.node_type).unwrap_or(ZoneKind::Repeat);
        let output = paired_output_id(node).and_then(|id| node_by_id.get(id).copied());
        let Some(output) = output.filter(|o| {
            is_zone_output(&o.node_type)
                && zone_kind_of(&o.node_type) == Some(kind)
                && !claimed.contains(&o.id)
        }) else {
            unpaired.insert(node.id.clone());
            continue;
        };
        claimed.insert(output.id.clone());
        zones.insert(
            node.id.clone(),
            Zone {
                id: node.id.clone(),
                kind,
                input_id: node.id.clone(),
                output_id: output.id.clone(),
                parent: None,
                depth: 0,
                members: OrderedSet::default(),
            },
        );
        zone_of_boundary.insert(node.id.clone(), node.id.clone());
        zone_of_boundary.insert(output.id.clone(), node.id.clone());
    }
    for node in nodes {
        if is_zone_output(&node.node_type) && !claimed.contains(&node.id) {
            unpaired.insert(node.id.clone());
        }
    }
    let mut invalid: FxHashSet<String> = edges
        .iter()
        .filter(|e| unpaired.contains(&e.source) || unpaired.contains(&e.target))
        .map(|e| e.id.clone())
        .collect();

    let ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    let implicit: Vec<(&str, &str)> = zones
        .values()
        .map(|z| (z.input_id.as_str(), z.output_id.as_str()))
        .collect();

    type Flags = FxHashMap<String, BTreeSet<String>>;
    let mut inside: Flags = FxHashMap::default();
    let mut ancestors: FxHashMap<String, BTreeSet<String>> = FxHashMap::default();

    fn enclosing(zones: &OrderedMap<Zone>, inside: &Flags, zone: &str) -> BTreeSet<String> {
        zones
            .get(zone)
            .and_then(|z| inside.get(&z.output_id))
            .cloned()
            .unwrap_or_default()
    }
    /// The zone of a flag set with the most enclosing zones; ties go to the
    /// smallest id, as TS's sorted scan picks them.
    fn innermost(
        zones: &OrderedMap<Zone>,
        inside: &Flags,
        flags: &BTreeSet<String>,
    ) -> Option<String> {
        let mut best: Option<(&String, usize)> = None;
        for z in flags {
            let depth = enclosing(zones, inside, z).len();
            if best.is_none_or(|(_, d)| depth > d) {
                best = Some((z, depth));
            }
        }
        best.map(|(z, _)| z.clone())
    }

    // 2. Propagate flags until no new link has to be invalidated.
    for _ in 0..=edges.len() {
        let valid: Vec<&GraphEdge> = edges.iter().filter(|e| !invalid.contains(&e.id)).collect();
        let mut incoming: FxHashMap<&str, Vec<&GraphEdge>> = FxHashMap::default();
        for e in &valid {
            incoming.entry(&e.target).or_default().push(e);
        }
        inside = FxHashMap::default();
        let mut after: Flags = FxHashMap::default();
        let mut newly_invalid: Vec<String> = Vec::new();
        let links: Vec<(&str, &str)> = valid
            .iter()
            .map(|e| (e.source.as_str(), e.target.as_str()))
            .chain(implicit.iter().copied())
            .collect();
        for id in topo_order(&ids, &links) {
            let node = node_by_id.get(id.as_str()).copied();
            let mut ins: BTreeSet<String> = BTreeSet::new();
            let mut aft: BTreeSet<String> = BTreeSet::new();
            for e in incoming.get(id.as_str()).into_iter().flatten() {
                ins.extend(inside.get(&e.source).into_iter().flatten().cloned());
                aft.extend(after.get(&e.source).into_iter().flatten().cloned());
            }
            let zone = zone_of_boundary.get(&id).and_then(|z| zones.get(z));
            if let Some(node) = node.filter(|n| root_only(n, &options.simulating)) {
                if !ins.is_empty()
                    && !matches!(node.node_type.as_str(), "frag-output" | "group-output")
                {
                    refused.insert(id.clone(), SIMULATION_REASON);
                }
                ins.clear();
            }
            let repeats_passes = node.is_some_and(|n| {
                n.is(PASS_REPEAT_INPUT)
                    || n.definition_ref()
                        .is_some_and(|r| options.looping.contains(r))
            });
            if repeats_passes {
                let in_repeat: Vec<String> = ins
                    .iter()
                    .filter(|z| {
                        zones
                            .get(*z)
                            .is_some_and(|zone| zone.kind == ZoneKind::Repeat)
                    })
                    .cloned()
                    .collect();
                for z in in_repeat {
                    ins.remove(&z);
                    refused.insert(id.clone(), REPEAT_REASON);
                }
            }
            if let Some(zone) = zone {
                if id == zone.input_id {
                    ins.insert(zone.id.clone());
                }
                if id == zone.output_id {
                    ins.extend(inside.get(&zone.input_id).into_iter().flatten().cloned());
                    ins.remove(&zone.id);
                    aft.insert(zone.id.clone());
                }
            }
            // Inside and after the same zone: the links bringing the inside
            // flag in are the culprits.
            for z in &ins {
                if !aft.contains(z) {
                    continue;
                }
                for e in incoming.get(id.as_str()).into_iter().flatten() {
                    if inside.get(&e.source).is_some_and(|s| s.contains(z)) {
                        newly_invalid.push(e.id.clone());
                    }
                }
            }
            inside.insert(id.clone(), ins);
            after.insert(id, aft);
        }
        // Inside two unrelated zones: keep the innermost chain, drop links
        // bringing in foreign zones.
        ancestors = zones
            .keys()
            .map(|z| (z.clone(), enclosing(&zones, &inside, z)))
            .collect();
        for id in &ids {
            let own = zone_of_boundary.get(*id);
            let mut flags = inside.get(*id).cloned().unwrap_or_default();
            if let Some(own) = own {
                flags.remove(own);
            }
            let Some(keep) = innermost(&zones, &inside, &flags) else {
                continue;
            };
            let mut chain = ancestors.get(&keep).cloned().unwrap_or_default();
            chain.insert(keep);
            let foreign: Vec<&String> = flags.iter().filter(|z| !chain.contains(*z)).collect();
            if foreign.is_empty() {
                continue;
            }
            let mut suspects: Vec<&GraphEdge> =
                incoming.get(*id).into_iter().flatten().copied().collect();
            if let Some(zone) = own
                .and_then(|z| zones.get(z))
                .filter(|z| z.output_id == *id)
            {
                suspects.extend(
                    incoming
                        .get(zone.input_id.as_str())
                        .into_iter()
                        .flatten()
                        .copied(),
                );
            }
            for e in suspects {
                if foreign
                    .iter()
                    .any(|z| inside.get(&e.source).is_some_and(|s| s.contains(*z)))
                {
                    newly_invalid.push(e.id.clone());
                }
            }
        }
        if newly_invalid.is_empty() {
            break;
        }
        invalid.extend(newly_invalid);
    }

    // 3. Nesting, depth and membership.
    let parents: Vec<(String, Option<String>, usize)> = zones
        .keys()
        .map(|z| {
            let outer = ancestors.get(z).cloned().unwrap_or_default();
            (z.clone(), innermost(&zones, &inside, &outer), outer.len())
        })
        .collect();
    for (id, parent, depth) in parents {
        let zone = zones.get_mut(&id).expect("listed");
        zone.parent = parent;
        zone.depth = depth;
    }
    let mut node_zone: FxHashMap<String, Option<String>> = FxHashMap::default();
    let mut memberships: Vec<(String, String)> = Vec::new();
    for id in &ids {
        if let Some(own) = zone_of_boundary.get(*id) {
            node_zone.insert((*id).to_owned(), Some(own.clone()));
            continue;
        }
        let zone = innermost(
            &zones,
            &inside,
            &inside.get(*id).cloned().unwrap_or_default(),
        );
        node_zone.insert((*id).to_owned(), zone.clone());
        let mut z = zone;
        while let Some(current) = z {
            memberships.push((current.clone(), (*id).to_owned()));
            z = zones.get(&current).and_then(|zone| zone.parent.clone());
        }
    }
    for (zone, member) in memberships {
        zones.get_mut(&zone).expect("known").members.insert(member);
    }
    let nested: Vec<(String, String, String)> = zones
        .values()
        .map(|z| (z.id.clone(), z.input_id.clone(), z.output_id.clone()))
        .collect();
    for (id, input, output) in nested {
        let mut z = zones.get(&id).and_then(|z| z.parent.clone());
        while let Some(current) = z {
            let outer = zones.get_mut(&current).expect("known");
            outer.members.insert(input.clone());
            outer.members.insert(output.clone());
            z = outer.parent.clone();
        }
    }

    // 4. Links may stay in a zone or enter nested zones, never leave one.
    let contains = |outer: &str, inner: Option<&String>| -> bool {
        let mut z = inner.cloned();
        while let Some(current) = z {
            if current == outer {
                return true;
            }
            z = zones.get(&current).and_then(|zone| zone.parent.clone());
        }
        false
    };
    let side_zone = |id: &str, boundary_is: fn(&Zone) -> &str| -> Option<String> {
        let zone = zone_of_boundary.get(id).and_then(|z| zones.get(z));
        match zone {
            Some(zone) if id == boundary_is(zone) => zone.parent.clone(),
            _ => node_zone.get(id).cloned().flatten(),
        }
    };
    let mut leaving: Vec<String> = Vec::new();
    for e in edges {
        if invalid.contains(&e.id) {
            continue;
        }
        let from = side_zone(&e.source, |z| &z.output_id);
        let to = side_zone(&e.target, |z| &z.input_id);
        if let Some(from) = from
            && !contains(&from, to.as_ref())
        {
            leaving.push(e.id.clone());
        }
    }
    invalid.extend(leaving);

    let mut reasons: OrderedMap<&'static str> = OrderedMap::default();
    for edge in edges {
        if !invalid.contains(&edge.id) {
            continue;
        }
        if let Some(reason) = refused.get(&edge.target) {
            reasons.insert(edge.id.clone(), *reason);
        }
    }
    ZoneAnalysis {
        zones,
        zone_of_boundary,
        node_zone,
        invalid_edges: invalid,
        reasons,
        unpaired,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{GroupRef, Point};
    use crate::types::HandleType;

    const ACC: &str = "acc";

    fn node(id: &str, node_type: &str) -> GraphNode {
        GraphNode::new(id, node_type, Point::default())
    }

    fn group(id: &str, definition: &str) -> GraphNode {
        let mut n = node(id, "node-group");
        n.group = Some(GroupRef {
            definition_ref: definition.into(),
            locked: false,
        });
        n
    }

    fn acc() -> ZoneItem {
        ZoneItem::new(ACC, "Accumulator", HandleType::Fixed(WgslType::F32))
    }

    /// A zone of `kind` named `id`: its input `<id>_in` pairs with `<id>_out`.
    fn zone(id: &str, kind: ZoneKind) -> Vec<GraphNode> {
        let (input, output) = kind.boundaries();
        let mut input_node = node(&format!("{id}_in"), input);
        input_node.data.paired_output = Some(format!("{id}_out"));
        let mut output_node = node(&format!("{id}_out"), output);
        output_node.data.items = Some(vec![acc()]);
        vec![input_node, output_node]
    }

    fn edge(source: &str, source_handle: &str, target: &str, target_handle: &str) -> GraphEdge {
        GraphEdge {
            id: format!("{source}.{source_handle}->{target}.{target_handle}"),
            source: source.into(),
            target: target.into(),
            source_handle: source_handle.into(),
            target_handle: target_handle.into(),
        }
    }

    fn analyze(nodes: &[GraphNode], edges: &[GraphEdge]) -> ZoneAnalysis {
        analyze_zones(nodes, edges, &ZoneOptions::default())
    }

    fn with_nodes(parts: Vec<Vec<GraphNode>>) -> Vec<GraphNode> {
        parts.into_iter().flatten().collect()
    }

    #[test]
    fn nodes_downstream_of_the_input_are_inside_and_invariants_are_not() {
        let nodes = with_nodes(vec![
            zone("z", ZoneKind::Repeat),
            vec![
                node("init", "declare"),
                node("body", "add"),
                node("out", "frag-output"),
            ],
        ]);
        let edges = [
            edge("init", "value", "z_in", ACC),
            edge("z_in", ACC, "body", "operands"),
            edge("body", "result", "z_out", ACC),
            edge("z_out", ACC, "out", "color"),
        ];
        let analysis = analyze(&nodes, &edges);
        assert_eq!(
            analysis.zones.get("z_in").map(|z| z.output_id.as_str()),
            Some("z_out")
        );
        assert_eq!(
            analysis.node_zone.get("body"),
            Some(&Some("z_in".to_owned()))
        );
        assert_eq!(analysis.node_zone.get("init"), Some(&None));
        assert_eq!(analysis.node_zone.get("out"), Some(&None));
        let members: Vec<&String> = analysis
            .zones
            .get("z_in")
            .expect("zone")
            .members
            .iter()
            .collect();
        assert_eq!(members, vec!["body"]);
        assert!(analysis.invalid_edges.is_empty());
    }

    #[test]
    fn links_leaving_a_zone_into_a_sink_are_invalid() {
        let nodes = with_nodes(vec![
            zone("z", ZoneKind::Repeat),
            vec![node("body", "add"), node("out", "frag-output")],
        ]);
        let edges = [
            edge("z_in", ACC, "body", "operands"),
            edge("body", "result", "z_out", ACC),
            edge("body", "result", "out", "color"),
        ];
        let analysis = analyze(&nodes, &edges);
        assert!(analysis.invalid_edges.contains("body.result->out.color"));
    }

    #[test]
    fn a_node_both_inside_and_after_a_zone_drops_the_link_bringing_it_in() {
        let nodes = with_nodes(vec![
            zone("z", ZoneKind::Repeat),
            vec![
                node("body", "add"),
                node("mix", "add"),
                node("out", "frag-output"),
            ],
        ]);
        let edges = [
            edge("z_in", ACC, "body", "operands"),
            edge("body", "result", "z_out", ACC),
            edge("body", "result", "mix", "operands"),
            edge("z_out", ACC, "mix", "operands"),
            edge("mix", "result", "out", "color"),
        ];
        let analysis = analyze(&nodes, &edges);
        let invalid: Vec<&String> = analysis.invalid_edges.iter().collect();
        assert_eq!(invalid, vec!["body.result->mix.operands"]);
        assert_eq!(analysis.node_zone.get("mix"), Some(&None));
    }

    #[test]
    fn links_merging_two_unrelated_zones_drop_one_of_them() {
        let nodes = with_nodes(vec![
            zone("a", ZoneKind::Repeat),
            zone("b", ZoneKind::Repeat),
            vec![node("both", "add")],
        ]);
        let edges = [
            edge("a_in", ACC, "both", "operands"),
            edge("b_in", ACC, "both", "operands"),
            edge("a_in", ACC, "a_out", ACC),
            edge("b_in", ACC, "b_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        assert_eq!(analysis.invalid_edges.len(), 1);
        assert!(analysis.node_zone.get("both").is_some_and(Option::is_some));
    }

    #[test]
    fn a_zone_whose_output_depends_on_another_zones_body_nests_in_it() {
        let nodes = with_nodes(vec![
            zone("a", ZoneKind::Repeat),
            zone("b", ZoneKind::Repeat),
            vec![node("both", "add")],
        ]);
        let edges = [
            edge("a_in", ACC, "both", "operands"),
            edge("b_in", ACC, "both", "operands"),
            edge("both", "result", "a_out", ACC),
            edge("a_out", ACC, "b_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        assert_eq!(
            analysis
                .zones
                .get("a_in")
                .and_then(|z| z.parent.clone())
                .as_deref(),
            Some("b_in")
        );
        assert!(analysis.invalid_edges.is_empty());
    }

    #[test]
    fn zones_fed_from_another_zones_body_nest_with_depth() {
        let nodes = with_nodes(vec![
            zone("outer", ZoneKind::Repeat),
            zone("inner", ZoneKind::Repeat),
        ]);
        let edges = [
            edge("outer_in", ACC, "inner_in", ACC),
            edge("inner_out", ACC, "outer_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        let inner = analysis.zones.get("inner_in").expect("inner zone");
        assert_eq!(inner.parent.as_deref(), Some("outer_in"));
        assert_eq!(inner.depth, 1);
        assert!(
            analysis
                .zones
                .get("outer_in")
                .expect("outer")
                .members
                .contains("inner_out")
        );
        assert!(analysis.invalid_edges.is_empty());
    }

    #[test]
    fn unpaired_zone_nodes_are_flagged_and_their_links_invalid() {
        let mut lonely = node("lonely", "repeat-output");
        lonely.data.items = Some(vec![acc()]);
        let nodes = vec![lonely, node("out", "frag-output")];
        let edges = [edge("lonely", ACC, "out", "color")];
        let analysis = analyze(&nodes, &edges);
        assert!(analysis.unpaired.contains("lonely"));
        assert_eq!(analysis.invalid_edges.len(), 1);
    }

    #[test]
    fn a_cycle_through_the_implicit_input_to_output_link_is_detected() {
        let nodes = with_nodes(vec![
            zone("z", ZoneKind::Repeat),
            vec![node("init", "declare"), node("body", "add")],
        ]);
        let edges = [
            edge("init", "value", "z_in", ACC),
            edge("z_in", ACC, "body", "operands"),
            edge("body", "result", "z_out", ACC),
        ];
        assert!(would_create_cycle(&nodes, &edges, "z_out", "z_in"));
        assert!(!would_create_cycle(&nodes, &edges, "init", "body"));
    }

    #[test]
    fn passes_zones_pair_and_keep_what_they_repeat_inside() {
        let nodes = with_nodes(vec![
            zone("p", ZoneKind::Passes),
            vec![node("init", "declare"), node("body", "add")],
        ]);
        let edges = [
            edge("init", "value", "p_in", ACC),
            edge("p_in", ACC, "body", "operands"),
            edge("body", "result", "p_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        assert_eq!(
            analysis.zones.get("p_in").map(|z| z.kind),
            Some(ZoneKind::Passes)
        );
        assert_eq!(
            analysis.zone_of_boundary.get("p_out"),
            Some(&"p_in".to_owned())
        );
        assert!(analysis.unpaired.is_empty());
        assert_eq!(
            analysis.node_zone.get("body"),
            Some(&Some("p_in".to_owned()))
        );
        assert_eq!(analysis.node_zone.get("init"), Some(&None));
    }

    #[test]
    fn a_passes_zone_inside_a_repeat_zone_is_invalid_with_a_reason() {
        let nodes = with_nodes(vec![
            zone("r", ZoneKind::Repeat),
            zone("p", ZoneKind::Passes),
        ]);
        let edges = [
            edge("r_in", ACC, "p_in", ACC),
            edge("p_in", ACC, "p_out", ACC),
            edge("p_out", ACC, "r_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        let invalid: Vec<&String> = analysis.invalid_edges.iter().collect();
        assert_eq!(invalid, vec!["r_in.acc->p_in.acc"]);
        let reason = analysis
            .reasons
            .get("r_in.acc->p_in.acc")
            .copied()
            .unwrap_or_default();
        assert!(reason.contains("runs inside one pass"), "{reason}");
    }

    #[test]
    fn a_repeat_zone_inside_a_passes_zone_is_valid() {
        let nodes = with_nodes(vec![
            zone("p", ZoneKind::Passes),
            zone("r", ZoneKind::Repeat),
        ]);
        let edges = [
            edge("p_in", ACC, "r_in", ACC),
            edge("r_in", ACC, "r_out", ACC),
            edge("r_out", ACC, "p_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        assert!(analysis.invalid_edges.is_empty());
        assert_eq!(
            analysis
                .zones
                .get("r_in")
                .and_then(|z| z.parent.clone())
                .as_deref(),
            Some("p_in")
        );
    }

    #[test]
    fn a_passes_zone_inside_a_simulation_is_valid_and_the_reverse_is_not() {
        let nodes = with_nodes(vec![
            zone("s", ZoneKind::Simulation),
            zone("p", ZoneKind::Passes),
        ]);
        let inside = [
            edge("s_in", ACC, "p_in", ACC),
            edge("p_in", ACC, "p_out", ACC),
            edge("p_out", ACC, "s_out", ACC),
        ];
        assert!(analyze(&nodes, &inside).invalid_edges.is_empty());

        let nodes = with_nodes(vec![
            zone("p", ZoneKind::Passes),
            zone("s", ZoneKind::Simulation),
        ]);
        let reversed = [
            edge("p_in", ACC, "s_in", ACC),
            edge("s_in", ACC, "s_out", ACC),
            edge("s_out", ACC, "p_out", ACC),
        ];
        let analysis = analyze(&nodes, &reversed);
        let invalid: Vec<&String> = analysis.invalid_edges.iter().collect();
        assert_eq!(invalid, vec!["p_in.acc->s_in.acc"]);
        let reason = analysis
            .reasons
            .get("p_in.acc->s_in.acc")
            .copied()
            .unwrap_or_default();
        assert!(reason.contains("steps once a frame"), "{reason}");
    }

    #[test]
    fn passes_zones_nest_in_passes_zones() {
        let nodes = with_nodes(vec![
            zone("outer", ZoneKind::Passes),
            zone("inner", ZoneKind::Passes),
        ]);
        let edges = [
            edge("outer_in", ACC, "inner_in", ACC),
            edge("inner_in", ACC, "inner_out", ACC),
            edge("inner_out", ACC, "outer_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        assert!(analysis.invalid_edges.is_empty());
        assert_eq!(
            analysis.zones.get("inner_in").map(|z| z.kind),
            Some(ZoneKind::Passes)
        );
    }

    #[test]
    fn a_group_computing_passes_is_refused_in_a_repeat_zone() {
        let nodes = with_nodes(vec![zone("r", ZoneKind::Repeat), vec![group("g", "loop")]]);
        let edges = [edge("r_in", ACC, "g", ACC), edge("g", ACC, "r_out", ACC)];
        let mut options = ZoneOptions::default();
        options.looping.insert("loop".into());
        let analysis = analyze_zones(&nodes, &edges, &options);
        let invalid: Vec<&String> = analysis.invalid_edges.iter().collect();
        assert_eq!(invalid, vec!["r_in.acc->g.acc"]);
        let reason = analysis
            .reasons
            .get("r_in.acc->g.acc")
            .copied()
            .unwrap_or_default();
        assert!(reason.contains("runs inside one pass"), "{reason}");
        assert!(analyze(&nodes, &edges).invalid_edges.is_empty());
    }

    #[test]
    fn a_group_computing_a_simulation_is_refused_in_a_passes_zone() {
        let nodes = with_nodes(vec![zone("p", ZoneKind::Passes), vec![group("g", "sim")]]);
        let edges = [edge("p_in", ACC, "g", ACC), edge("g", ACC, "p_out", ACC)];
        let mut options = ZoneOptions::default();
        options.simulating.insert("sim".into());
        let analysis = analyze_zones(&nodes, &edges, &options);
        let invalid: Vec<&String> = analysis.invalid_edges.iter().collect();
        assert_eq!(invalid, vec!["p_in.acc->g.acc"]);
        let reason = analysis
            .reasons
            .get("p_in.acc->g.acc")
            .copied()
            .unwrap_or_default();
        assert!(reason.contains("steps once a frame"), "{reason}");
    }

    #[test]
    fn zone_items_of_a_passes_zone_may_be_textures_and_a_repeat_zones_may_not() {
        let texture = ZoneItem::new("img", "Image", HandleType::Fixed(WgslType::Texture));
        let mut passes = node("p_out", "pass-repeat-output");
        passes.data.items = Some(vec![texture.clone()]);
        assert_eq!(zone_items(Some(&passes)).len(), 1);
        let mut repeat = node("r_out", "repeat-output");
        repeat.data.items = Some(vec![texture]);
        assert!(zone_items(Some(&repeat)).is_empty());
    }

    #[test]
    fn passes_iterations_are_capped_at_max_pass_iterations() {
        assert_eq!(MAX_PASS_ITERATIONS, 4096);
        let mut input = node("p_in", PASS_REPEAT_INPUT);
        input.data.max_iterations = Some(1_000_000_000);
        assert_eq!(zone_max_iterations(&input), MAX_PASS_ITERATIONS);
    }
}
