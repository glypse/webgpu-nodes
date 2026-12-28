//! Workgroup uniformity in compute zones: which values are the same for every
//! invocation of a dispatch, which Workgroup Shares sit in uniform control flow,
//! and which Workgroup Reads may load with `workgroupUniformLoad`.
//!
//! A value that can't be proved uniform is treated as varying, so WGSL's own
//! uniformity rules never reject a program core accepted.

use rustc_hash::{FxHashMap, FxHashSet};

use crate::graph::{GROUP_INPUT, GraphDocument, GraphEdge, GraphNode, GraphProject};
use crate::nodes::{
    INVOCATION, INVOCATION_LOCAL, INVOCATION_LOCAL_INDEX, INVOCATION_WORKGROUP, READ_INDEX,
    SAMPLE_TEXTURE, SAMPLE_TEXTURE_UV, SHARED_HANDLE, WORKGROUP_READ, WORKGROUP_SHARE,
};
use crate::types::{GroupHandleDef, TypeResolver};
use crate::zones::{
    COMPUTE_INPUT, ITERATIONS_HANDLE, TEXEL_HANDLE, UV_HANDLE, Zone, ZoneAnalysis, ZoneKind,
    ZoneOptions, compute_zone_of, is_root, zone_items,
};

/// The `uv` reader's node type: the fragment's UV, which differs per pixel.
const UV_NODE: &str = "uv";

const SHARE_REASON: &str = "A Workgroup Share runs once per iteration of its repeat zone, so the zone's iterations must be the same for every invocation of the dispatch.";

/// Whether a node's outputs vary between a dispatch's invocations whatever its inputs
/// are. A group whose definition holds such a node varies too. A Workgroup Read
/// varies as well: outside the project's root it can't be proved uniform, since the
/// group may be called from anywhere (see `Check::uniform_reads`).
pub fn varies_by_itself(node: &GraphNode) -> bool {
    node.is(UV_NODE)
        || node.is(INVOCATION)
        || node.is(COMPUTE_INPUT)
        || node.is(SAMPLE_TEXTURE)
        || node.is(WORKGROUP_READ)
}

/// A group input whose value is the same at every call and invocation: an enum, a
/// bool, or an integer compiled in.
fn uniform_input(handle: &GroupHandleDef) -> bool {
    handle.compiled == Some(true) || handle.variants.is_some()
}

/// Whether a node shares or reads workgroup memory, which `check_workgroups` has to look into.
pub fn holds_workgroup_memory(n: &GraphNode, options: &ZoneOptions) -> bool {
    n.is(WORKGROUP_SHARE)
        || n.is(WORKGROUP_READ)
        || n.definition_ref()
            .is_some_and(|r| options.sharing.contains(r) || options.reading.contains(r))
}

/// Adds the workgroup checks to a document's zone analysis: a repeat zone whose count
/// varies and encloses a Workgroup Share has that count link made invalid, and the
/// Workgroup Reads that may load uniformly are recorded in `uniform_reads`.
///
/// A group's definition is checked on its own, as if its inputs may vary at every
/// call, so a count from a group input that isn't compiled is refused there.
pub fn check_workgroups(
    resolver: &TypeResolver,
    project: &GraphProject,
    doc: &GraphDocument,
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    options: &ZoneOptions,
    analysis: ZoneAnalysis,
) -> ZoneAnalysis {
    if !nodes.iter().any(|n| holds_workgroup_memory(n, options)) {
        return analysis;
    }
    let check = Check::new(resolver, project, doc, nodes, edges, options, &analysis);
    // Flagging a count makes it disconnected, so later rounds see it as a constant.
    // Each round only adds invalid links, so this ends.
    let mut invalid = analysis.invalid_edges.clone();
    let mut reasons = Vec::new();
    let uniform_reads = loop {
        let varying = check.solve(&invalid);
        let flagged = check.flagged_counts(&varying, &invalid);
        if flagged.is_empty() {
            break check.uniform_reads(&varying, &invalid);
        }
        for (edge, reason) in flagged {
            invalid.insert(edge.clone());
            reasons.push((edge, reason));
        }
    };
    let mut analysis = analysis;
    analysis.invalid_edges = invalid;
    for (edge, reason) in reasons {
        analysis.reasons.insert(edge, reason);
    }
    analysis.uniform_reads = uniform_reads;
    analysis
}

/// What a solve found: nodes whose every output varies, and single outputs that do.
struct Varying {
    nodes: FxHashSet<String>,
    outputs: FxHashSet<(String, String)>,
}

struct Check<'a> {
    resolver: &'a TypeResolver,
    project: &'a GraphProject,
    options: &'a ZoneOptions,
    analysis: &'a ZoneAnalysis,
    nodes: &'a [GraphNode],
    by_id: FxHashMap<&'a str, &'a GraphNode>,
    incoming: FxHashMap<&'a str, Vec<&'a GraphEdge>>,
    root: bool,
    inputs: &'a [GroupHandleDef],
}

impl<'a> Check<'a> {
    fn new(
        resolver: &'a TypeResolver,
        project: &'a GraphProject,
        doc: &'a GraphDocument,
        nodes: &'a [GraphNode],
        edges: &'a [GraphEdge],
        options: &'a ZoneOptions,
        analysis: &'a ZoneAnalysis,
    ) -> Self {
        let mut incoming: FxHashMap<&str, Vec<&GraphEdge>> = FxHashMap::default();
        for edge in edges {
            incoming.entry(edge.target.as_str()).or_default().push(edge);
        }
        Self {
            resolver,
            project,
            options,
            analysis,
            nodes,
            by_id: nodes.iter().map(|n| (n.id.as_str(), n)).collect(),
            incoming,
            root: is_root(project, doc),
            inputs: &doc.inputs,
        }
    }

    /// The compute zone enclosing a node, if any.
    fn in_compute(&self, node: &str) -> bool {
        compute_zone_of(&self.analysis.zones, &self.analysis.node_zone, node).is_some()
    }

    /// The repeat zones enclosing a node, innermost first.
    fn enclosing_repeats(&self, node: &str) -> Vec<&'a Zone> {
        let mut repeats = Vec::new();
        let mut current = self.analysis.node_zone.get(node).cloned().flatten();
        while let Some(id) = current {
            let Some(zone) = self.analysis.zones.get(&id) else {
                break;
            };
            if zone.kind == ZoneKind::Repeat {
                repeats.push(zone);
            }
            current = zone.parent.clone();
        }
        repeats
    }

    /// Whether a node shares workgroup memory: a Share, or a group holding one.
    fn shares(&self, node: &GraphNode) -> bool {
        node.is(WORKGROUP_SHARE)
            || node
                .definition_ref()
                .is_some_and(|r| self.options.sharing.contains(r))
    }

    fn valid_into(&self, invalid: &FxHashSet<String>, target: &str) -> Vec<&'a GraphEdge> {
        self.incoming
            .get(target)
            .into_iter()
            .flatten()
            .copied()
            .filter(|e| !invalid.contains(&e.id))
            .collect()
    }

    /// Whether a link carries a value that varies. A texture linked to a value is
    /// sampled at the pixel, so it varies too.
    fn edge_varies(&self, edge: &GraphEdge, varying: &Varying) -> bool {
        if edge.source_handle == SHARED_HANDLE || edge.target_handle == SHARED_HANDLE {
            return false;
        }
        let bindings = Default::default();
        // A buffer is the same to every invocation, as a texture is.
        if self.by_id.get(edge.source.as_str()).is_some_and(|source| {
            self.resolver
                .resolve(self.project, source, &bindings)
                .output_handle_type(&edge.source_handle)
                .is_buffer()
        }) {
            return false;
        }
        if varying.nodes.contains(&edge.source)
            || varying
                .outputs
                .contains(&(edge.source.clone(), edge.source_handle.clone()))
        {
            return true;
        }
        let (Some(source), Some(target)) = (
            self.by_id.get(edge.source.as_str()),
            self.by_id.get(edge.target.as_str()),
        ) else {
            return false;
        };
        let source_texture = self
            .resolver
            .resolve(self.project, source, &bindings)
            .output_handle_type(&edge.source_handle)
            .is_texture();
        let target_texture = self
            .resolver
            .resolve(self.project, target, &bindings)
            .input_type(&edge.target_handle)
            .is_some_and(|t| t.is_texture());
        source_texture && !target_texture
    }

    /// Which values vary across a dispatch's invocations, with the `invalid` links
    /// disconnected. Starts from what varies by construction and spreads along links
    /// until nothing changes, so a loop carrying a varying value around is caught.
    fn solve(&self, invalid: &FxHashSet<String>) -> Varying {
        let mut varying = Varying {
            nodes: FxHashSet::default(),
            outputs: FxHashSet::default(),
        };
        let mut boundaries: FxHashMap<&str, &Zone> = FxHashMap::default();
        for zone in self.analysis.zones.values() {
            boundaries.insert(zone.input_id.as_str(), zone);
            boundaries.insert(zone.output_id.as_str(), zone);
        }
        for node in self.nodes {
            if node.is(COMPUTE_INPUT) {
                for handle in [TEXEL_HANDLE, UV_HANDLE] {
                    varying.outputs.insert((node.id.clone(), handle.to_owned()));
                }
            } else if node.is(GROUP_INPUT) {
                for handle in self.inputs.iter().filter(|h| !uniform_input(h)) {
                    varying.outputs.insert((node.id.clone(), handle.id.clone()));
                }
            } else if node.is(INVOCATION) {
                // `workgroup` is the workgroup id, which WGSL can't read uniformly
                // from the private variable the invocation's values are kept in.
                for handle in [
                    INVOCATION_LOCAL,
                    INVOCATION_LOCAL_INDEX,
                    INVOCATION_WORKGROUP,
                ] {
                    varying.outputs.insert((node.id.clone(), handle.to_owned()));
                }
            } else if node.is(UV_NODE) {
                varying.nodes.insert(node.id.clone());
            } else if node.is(SAMPLE_TEXTURE)
                && !self
                    .valid_into(invalid, &node.id)
                    .iter()
                    .any(|e| e.target_handle == SAMPLE_TEXTURE_UV)
            {
                // Without a `uv` link the sample reads the fragment's UV.
                varying.nodes.insert(node.id.clone());
            }
        }
        loop {
            let mut changed = false;
            for node in self.nodes {
                if let Some(zone) = boundaries.get(node.id.as_str()) {
                    if zone.kind == ZoneKind::Repeat && zone.output_id == node.id {
                        changed |= self.spread_repeat_items(zone, invalid, &mut varying);
                    }
                    continue;
                }
                if varying.nodes.contains(&node.id) {
                    continue;
                }
                // Outside the root a read is plain, the group's inputs and flow being
                // unknown here, and workgroup memory read plainly varies.
                let read_in_varying_flow = node.is(WORKGROUP_READ)
                    && (!self.root || self.flow_varies(&node.id, &varying, invalid));
                let spreads = read_in_varying_flow
                    || node
                        .definition_ref()
                        .is_some_and(|r| self.options.varying.contains(r))
                    || self
                        .valid_into(invalid, &node.id)
                        .iter()
                        .any(|e| self.edge_varies(e, &varying));
                if spreads {
                    varying.nodes.insert(node.id.clone());
                    changed = true;
                }
            }
            if !changed {
                return varying;
            }
        }
    }

    /// The link to a repeat zone's iterations, when the count it gives varies.
    fn varying_count(
        &self,
        zone: &Zone,
        varying: &Varying,
        invalid: &FxHashSet<String>,
    ) -> Option<&'a GraphEdge> {
        self.valid_into(invalid, &zone.input_id)
            .into_iter()
            .find(|e| e.target_handle == ITERATIONS_HANDLE)
            .filter(|e| self.edge_varies(e, varying))
    }

    /// Whether a repeat zone around a node runs a varying number of times.
    fn flow_varies(&self, node: &str, varying: &Varying, invalid: &FxHashSet<String>) -> bool {
        self.enclosing_repeats(node)
            .into_iter()
            .any(|zone| self.varying_count(zone, varying, invalid).is_some())
    }

    /// A repeat zone's item is its initial value on the first iteration and the body's
    /// result after, so it varies when either does, or when the invocations stop after
    /// different iterations. Returns whether anything was added.
    fn spread_repeat_items(
        &self,
        zone: &Zone,
        invalid: &FxHashSet<String>,
        varying: &mut Varying,
    ) -> bool {
        let Some(output) = self.by_id.get(zone.output_id.as_str()) else {
            return false;
        };
        let feeds: Vec<&GraphEdge> = self
            .valid_into(invalid, &zone.input_id)
            .into_iter()
            .chain(self.valid_into(invalid, &zone.output_id))
            .collect();
        let count_varies = self.varying_count(zone, varying, invalid).is_some();
        let mut changed = false;
        for item in zone_items(Some(output)) {
            let varies = count_varies
                || feeds
                    .iter()
                    .filter(|e| e.target_handle == item.id)
                    .any(|e| self.edge_varies(e, varying));
            if varies {
                for id in [&zone.input_id, &zone.output_id] {
                    changed |= varying.outputs.insert((id.clone(), item.id.clone()));
                }
            }
        }
        changed
    }

    /// The count link of each repeat zone that has a varying count and encloses a
    /// Workgroup Share, with the reason it's invalid. Outside the root a share is
    /// checked wherever it sits, since its group may be called in a compute zone.
    fn flagged_counts(
        &self,
        varying: &Varying,
        invalid: &FxHashSet<String>,
    ) -> Vec<(String, &'static str)> {
        let mut flagged: Vec<(String, &'static str)> = Vec::new();
        for node in self
            .nodes
            .iter()
            .filter(|n| self.shares(n) && (!self.root || self.in_compute(&n.id)))
        {
            for zone in self.enclosing_repeats(&node.id) {
                if let Some(edge) = self.varying_count(zone, varying, invalid)
                    && !flagged.iter().any(|(id, _)| *id == edge.id)
                {
                    flagged.push((edge.id.clone(), SHARE_REASON));
                }
            }
        }
        flagged
    }

    /// The Workgroup Reads whose index is uniform, in uniform control flow. Only the
    /// root's: a group's reads may be called from a varying flow, so they stay plain.
    fn uniform_reads(&self, varying: &Varying, invalid: &FxHashSet<String>) -> FxHashSet<String> {
        let mut found = FxHashSet::default();
        if !self.root {
            return found;
        }
        for node in self
            .nodes
            .iter()
            .filter(|n| n.is(WORKGROUP_READ) && self.in_compute(&n.id))
        {
            let index_varies = self
                .valid_into(invalid, &node.id)
                .into_iter()
                .filter(|e| e.target_handle == READ_INDEX)
                .any(|e| self.edge_varies(e, varying));
            if !index_varies && !self.flow_varies(&node.id, varying, invalid) {
                found.insert(node.id.clone());
            }
        }
        found
    }
}
