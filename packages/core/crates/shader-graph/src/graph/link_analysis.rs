//! `linkAnalysis`: the pass and frame value analyses of one document, answered as what changed
//! since the answer the front end holds. An edit changes a few of them, and sending them all
//! costs more than finding them.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use rustc_hash::{FxHashMap, FxHashSet};

use super::query_results::{FrameLinkWire, LinkAnalysisWire, TextureLinkWire};
use super::revisions::Touched;
use super::{GraphDocument, GraphEdge, GraphModel, GraphNode, ROOT_ID};
use crate::codegen::CodegenGraph;
use crate::frame::FrameValueAnalysis;
use crate::passes::{Instance, PassAnalysis, TextureSources};
use crate::zones::ZoneAnalysis;

/// The most documents' answers kept.
const PATHS_KEPT: usize = 32;

/// What the front end holds of one document's analyses.
#[derive(Default)]
struct Held {
    version: u64,
    pass: FxHashMap<String, Option<TextureLinkWire>>,
    outputs: FxHashMap<String, Vec<(String, bool)>>,
    frame: FxHashMap<String, Option<FrameLinkWire>>,
    /// What the answers were made at, for the next to see what an edit since touched.
    at: Option<Stamp>,
    /// The root's links' ends, by link id, as they were at `at`, which an edit that removes or
    /// moves a link no longer shows.
    ends: FxHashMap<String, (String, String)>,
    /// The root's zones as they were at `at`.
    zones: Option<Rc<ZoneAnalysis>>,
    /// Whether finding the answers met a value depending on itself, which makes them depend on
    /// the order they are found in: they are never found by parts.
    cyclic: bool,
}

/// What an answer was made at: the analysis revision, and the root it was a document of (a root
/// made again has no touched nodes to tell).
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    analysis: u64,
    root: u64,
}

/// The answers last given out, by path, each with the version the front end then holds.
#[derive(Default)]
pub struct LinkStore {
    held: RefCell<Vec<(Vec<String>, Held)>>,
    /// How many links and nodes the last answer found the analyses of.
    work: std::cell::Cell<(usize, usize)>,
}

/// The versions given out, which no two answers share, of any model.
static VERSIONS: AtomicU64 = AtomicU64::new(0);

impl Clone for LinkStore {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// Records `new` for `id` in `held` and `wire` if it isn't what `held` has.
fn note<T: Clone + PartialEq>(
    held: &mut FxHashMap<String, T>,
    wire: &mut indexmap::IndexMap<String, T>,
    id: &str,
    new: T,
) {
    if held.get(id) != Some(&new) {
        held.insert(id.to_owned(), new.clone());
        wire.insert(id.to_owned(), new);
    }
}

/// Drops from `held` the ids not in `present`, which hold all of the ids the caller noted.
fn forget<T>(
    held: &mut FxHashMap<String, T>,
    present: impl Iterator<Item = String>,
    count: usize,
) -> Vec<String> {
    if held.len() <= count {
        return Vec::new();
    }
    let present: FxHashSet<String> = present.collect();
    let gone: Vec<String> = held
        .keys()
        .filter(|id| !present.contains(*id))
        .cloned()
        .collect();
    for id in &gone {
        held.remove(id);
    }
    gone
}

/// The analyses of one document through one `TextureSources`, and the document.
struct Run<'a, 'g> {
    model: &'a GraphModel,
    path: &'a [String],
    doc: &'g GraphDocument,
    instance: Option<Rc<Instance<'g>>>,
    passes: PassAnalysis<'g>,
    frames: FrameValueAnalysis<'g>,
    /// The links and nodes answered.
    work: std::cell::Cell<(usize, usize)>,
}

/// Runs `f` over the analyses of the document at `path`, and counts what it answered.
fn with_run<R>(model: &GraphModel, path: &[String], f: impl FnOnce(&Run<'_, '_>) -> R) -> R {
    let graph = CodegenGraph {
        project: &model.project,
        resolver: &model.resolver,
    };
    let sources = TextureSources::new(graph);
    let passes = PassAnalysis::with_sources(graph, sources.clone());
    let last = model.plans.last();
    let frames = FrameValueAnalysis::after_with(
        graph,
        sources.clone(),
        last.as_deref()
            .map(|cached| (&cached.reuse.frame, &cached.plan.frame)),
    );
    let instance = sources.instance(path);
    let doc = instance
        .as_ref()
        .map_or_else(|| model.document_at(path), |instance| instance.doc);
    let run = Run {
        model,
        path,
        doc,
        instance,
        passes,
        frames,
        work: std::cell::Cell::default(),
    };
    let result = f(&run);
    let (edges, nodes) = run.work.get();
    let (before_edges, before_nodes) = model.links.work.get();
    model
        .links
        .work
        .set((before_edges + edges, before_nodes + nodes));
    result
}

impl Run<'_, '_> {
    /// Notes the answers for `edge`.
    fn edge(&self, held: &mut Held, wire: &mut LinkAnalysisWire, edge: &GraphEdge) {
        let (edges, nodes) = self.work.get();
        self.work.set((edges + 1, nodes));
        let (pass, frame) = match &self.instance {
            Some(instance) => (
                self.passes
                    .link_in(self.path, instance, edge)
                    .as_ref()
                    .map(TextureLinkWire::from),
                self.frames
                    .link_in(instance, edge)
                    .as_ref()
                    .map(FrameLinkWire::from),
            ),
            None => (None, None),
        };
        note(&mut held.pass, &mut wire.pass, &edge.id, pass);
        note(&mut held.frame, &mut wire.frame, &edge.id, frame);
    }

    /// Notes the outputs of the node at `index`, with what is a frame value among them.
    fn node(
        &self,
        held: &mut Held,
        wire: &mut LinkAnalysisWire,
        index: usize,
        node: &GraphNode,
        flags: &mut Vec<bool>,
    ) {
        let (edges, nodes) = self.work.get();
        self.work.set((edges, nodes + 1));
        flags.clear();
        let fresh = match &self.instance {
            Some(instance) => {
                let types = instance.types(node);
                flags.extend(types.resolved_outputs.iter().map(|o| {
                    self.frames
                        .output_at(instance, Some(index), &o.id)
                        .is_frame()
                }));
                let same = held.outputs.get(&node.id).is_some_and(|old| {
                    old.len() == flags.len()
                        && old
                            .iter()
                            .zip(types.resolved_outputs.iter().zip(&*flags))
                            .all(|((id, f), (o, g))| *id == o.id && f == g)
                });
                (!same).then(|| {
                    types
                        .resolved_outputs
                        .iter()
                        .zip(&*flags)
                        .map(|(o, &f)| (o.id.clone(), f))
                        .collect::<Vec<_>>()
                })
            }
            None => {
                let outputs: Vec<(String, bool)> = self
                    .model
                    .resolve_node_outputs_at(&node.id, self.path)
                    .into_iter()
                    .map(|o| (o.id, false))
                    .collect();
                (held.outputs.get(&node.id) != Some(&outputs)).then_some(outputs)
            }
        };
        if let Some(outputs) = fresh {
            wire.outputs
                .insert(node.id.clone(), outputs.iter().cloned().collect());
            held.outputs.insert(node.id.clone(), outputs);
        }
    }

    /// Every answer of the document, against what `held` has.
    fn all(&self, held: &mut Held, wire: &mut LinkAnalysisWire) {
        let doc = self.doc;
        for edge in doc.edges() {
            self.edge(held, wire, edge);
        }
        let edges = doc.edges().len();
        let ids = || doc.edges().iter().map(|edge| edge.id.clone());
        wire.pass_removed
            .extend(forget(&mut held.pass, ids(), edges));
        wire.frame_removed
            .extend(forget(&mut held.frame, ids(), edges));

        let mut flags: Vec<bool> = Vec::new();
        for (index, node) in doc.nodes().iter().enumerate() {
            self.node(held, wire, index, node, &mut flags);
        }
        wire.outputs_removed.extend(forget(
            &mut held.outputs,
            doc.nodes().iter().map(|node| node.id.clone()),
            doc.nodes().len(),
        ));
        held.cyclic = self.frames.hit_cycle();
        if self.path.is_empty() && self.instance.is_some() {
            held.ends = doc
                .edges()
                .iter()
                .map(|e| (e.id.clone(), (e.source.clone(), e.target.clone())))
                .collect();
            held.zones = self.instance.as_ref().map(|i| i.zones.clone());
        }
    }

    /// The answers of the root that an edit touching `touched` can have changed, against what
    /// `held` has; `false` when this can't tell, or the answers found depend on the order they
    /// were found in: the whole of them are to be answered then, by another walk. What `held`
    /// and `wire` hold then is still what the front end has and what it is to be told.
    ///
    /// An answer for a link reads its source's output (the nodes upstream of it, through their
    /// types, textures and frame values) and its target's input (the node's type and
    /// descriptor, and which link feeds the input), and for a node the same of its outputs: so
    /// what an edit can change is what is downstream of the nodes and links it touched, or of
    /// the zones it changed. What no edit of the root reaches, because it reads further, makes
    /// the revision log say so (a definition, the settings, the assets, a root made again).
    fn touched(&self, held: &mut Held, wire: &mut LinkAnalysisWire, touched: &Touched) -> bool {
        let Some(instance) = &self.instance else {
            return false;
        };
        let (Some(old), doc) = (held.zones.clone(), self.doc) else {
            return false;
        };
        let new = &instance.zones;
        let mut nodes: Vec<String> = touched.nodes.clone();
        let mut edges: Vec<String> = touched.edges.clone();
        if !zone_changes(&old, new, &mut nodes, &mut edges) {
            return false;
        }
        for id in &edges {
            if let Some(edge) = doc.edge(id) {
                nodes.push(edge.source.clone());
                nodes.push(edge.target.clone());
            }
            if let Some((source, target)) = held.ends.get(id) {
                nodes.push(source.clone());
                nodes.push(target.clone());
            }
        }
        let count = doc.nodes().len();
        // A zone's input and output node both answer for the whole zone, from the inputs of both:
        // what reaches one reaches the other. The zones are the same ones before and after.
        let partners: FxHashMap<usize, usize> = new
            .zones
            .values()
            .filter_map(|zone| {
                Some((
                    doc.node_index(&zone.input_id)?,
                    doc.node_index(&zone.output_id)?,
                ))
            })
            .flat_map(|(input, output)| [(input, output), (output, input)])
            .collect();
        let mut affected = vec![false; count];
        let mut stack: Vec<usize> = Vec::new();
        for id in &nodes {
            if let Some(index) = doc.node_index(id)
                && !affected[index]
            {
                affected[index] = true;
                stack.push(index);
            }
        }

        // What each link joins, and the links out of each node, by place.
        let none = u32::MAX;
        let ends: Vec<(u32, u32)> = doc
            .edges()
            .iter()
            .enumerate()
            .map(|(place, edge)| {
                let (source, target) = match instance.ends_at(place) {
                    (None, None) => (doc.node_index(&edge.source), doc.node_index(&edge.target)),
                    ends => ends,
                };
                let at = |i: Option<usize>| i.map_or(none, |i| i as u32);
                (at(source), at(target))
            })
            .collect();
        let mut starts = vec![0u32; count + 1];
        for &(source, _) in &ends {
            if source != none {
                starts[source as usize + 1] += 1;
            }
        }
        for i in 0..count {
            starts[i + 1] += starts[i];
        }
        let mut fill = starts.clone();
        let mut out = vec![0u32; starts[count] as usize];
        for (place, &(source, _)) in ends.iter().enumerate() {
            if source != none {
                out[fill[source as usize] as usize] = place as u32;
                fill[source as usize] += 1;
            }
        }
        while let Some(node) = stack.pop() {
            if let Some(&partner) = partners.get(&node)
                && !affected[partner]
            {
                affected[partner] = true;
                stack.push(partner);
            }
            for &place in &out[starts[node] as usize..starts[node + 1] as usize] {
                let target = ends[place as usize].1;
                if target != none && !affected[target as usize] {
                    affected[target as usize] = true;
                    stack.push(target as usize);
                }
            }
        }

        let hit = |i: u32| i != none && affected[i as usize];
        for (place, edge) in doc.edges().iter().enumerate() {
            let (source, target) = ends[place];
            if hit(source) || hit(target) {
                self.edge(held, wire, edge);
            }
        }
        let mut flags: Vec<bool> = Vec::new();
        for (index, node) in doc.nodes().iter().enumerate() {
            if affected[index] {
                self.node(held, wire, index, node, &mut flags);
            }
        }

        for id in &touched.edges {
            match doc.edge(id) {
                Some(edge) => {
                    held.ends
                        .insert(id.clone(), (edge.source.clone(), edge.target.clone()));
                }
                None => {
                    held.ends.remove(id);
                    if held.pass.remove(id).is_some() {
                        wire.pass_removed.push(id.clone());
                    }
                    if held.frame.remove(id).is_some() {
                        wire.frame_removed.push(id.clone());
                    }
                }
            }
        }
        for id in &touched.nodes {
            if !doc.has_node(id) && held.outputs.remove(id).is_some() {
                wire.outputs_removed.push(id.clone());
            }
        }
        held.zones = Some(new.clone());
        // What a value that depends on itself comes to depends on where the walk entered it.
        !self.frames.hit_cycle()
    }
}

/// Adds to `nodes` and `edges` what the zones of `new` say differently from those of `old`.
/// `false` when the zones themselves differ, which reaches everything.
fn zone_changes(
    old: &ZoneAnalysis,
    new: &ZoneAnalysis,
    nodes: &mut Vec<String>,
    edges: &mut Vec<String>,
) -> bool {
    if std::ptr::eq(old, new) {
        return true;
    }
    if old.zones.len() != new.zones.len() {
        return false;
    }
    for (id, zone) in &new.zones {
        let Some(before) = old.zones.get(id) else {
            return false;
        };
        if before.kind != zone.kind
            || before.input_id != zone.input_id
            || before.output_id != zone.output_id
            || before.parent != zone.parent
            || before.depth != zone.depth
        {
            return false;
        }
        if before.members != zone.members {
            nodes.extend(before.members.iter().chain(&zone.members).cloned());
        }
    }
    fn differ<'a>(old: &'a FxHashSet<String>, new: &'a FxHashSet<String>, into: &mut Vec<String>) {
        into.extend(old.symmetric_difference(new).cloned());
    }
    differ(&old.invalid_edges, &new.invalid_edges, edges);
    differ(&old.unpaired, &new.unpaired, nodes);
    differ(&old.uniform_reads, &new.uniform_reads, nodes);
    edges.extend(
        new.reasons
            .iter()
            .filter(|(id, why)| old.reasons.get(*id) != Some(why))
            .map(|(id, _)| id.clone())
            .chain(
                old.reasons
                    .keys()
                    .filter(|id| !new.reasons.contains_key(*id))
                    .cloned(),
            ),
    );
    if !old.zones.is_empty() {
        for (id, zone) in &new.zone_of_boundary {
            if old.zone_of_boundary.get(id) != Some(zone) {
                nodes.push(id.clone());
            }
        }
        nodes.extend(
            old.zone_of_boundary
                .keys()
                .filter(|id| !new.zone_of_boundary.contains_key(*id))
                .cloned(),
        );
        for (id, zone) in &new.node_zone {
            if old.node_zone.get(id) != Some(zone) {
                nodes.push(id.clone());
            }
        }
        nodes.extend(
            old.node_zone
                .keys()
                .filter(|id| !new.node_zone.contains_key(*id))
                .cloned(),
        );
    }
    true
}

impl GraphModel {
    /// The analyses of the document at `path` as changed since the answer with version `since`
    /// (whole when that isn't the last given out for the path).
    pub(crate) fn link_analysis(&self, path: &[String], since: Option<u64>) -> LinkAnalysisWire {
        let now = Stamp {
            analysis: self.project.analysis_revision(),
            root: self.project.doc_stamp(ROOT_ID).map_or(0, |(born, _)| born),
        };
        self.links.work.set((0, 0));
        let mut kept = self.links.held.borrow_mut();
        let at = kept.iter().position(|(key, _)| key == path);
        let continues = at.is_some_and(|at| Some(kept[at].1.version) == since);
        let mut held = match at {
            Some(at) if continues => std::mem::take(&mut kept[at].1),
            _ => Held::default(),
        };
        let mut wire = LinkAnalysisWire {
            full: !continues,
            ..LinkAnalysisWire::default()
        };

        let before = held.at.filter(|_| continues);
        let mut done = false;
        #[cfg(debug_assertions)]
        let mut detail = String::from("nothing touched");
        if before == Some(now) {
            // Nothing the analyses answer has changed.
            done = true;
        } else if let Some(before) = before
            && path.is_empty()
            && !held.cyclic
            && before.root == now.root
            && let Some(touched) = self.project.analysis_touched_since(before.analysis)
        {
            done = with_run(self, path, |run| {
                run.touched(&mut held, &mut wire, &touched)
            });
            #[cfg(debug_assertions)]
            {
                detail = format!(
                    "touched nodes {:?} edges {:?}",
                    touched.nodes, touched.edges
                );
            }
        }
        if !done {
            with_run(self, path, |run| run.all(&mut held, &mut wire));
        }
        let work = self.links.work.get();
        #[cfg(debug_assertions)]
        if done {
            self.assert_fresh(path, &held, &detail);
        }
        held.at = Some(now);
        self.links.work.set(work);

        let changed = wire.full
            || !(wire.pass.is_empty()
                && wire.pass_removed.is_empty()
                && wire.outputs.is_empty()
                && wire.outputs_removed.is_empty()
                && wire.frame.is_empty()
                && wire.frame_removed.is_empty());
        if changed {
            held.version = VERSIONS.fetch_add(1, Ordering::Relaxed) + 1;
        } else {
            held.version = since.unwrap_or_default();
        }
        wire.version = held.version;
        match at {
            Some(at) => kept[at].1 = held,
            None => {
                if kept.len() >= PATHS_KEPT {
                    kept.remove(0);
                }
                kept.push((path.to_vec(), held));
            }
        }
        wire
    }

    /// How many links and nodes the last `linkAnalysis` found the analyses of: what an edit
    /// reached, or all of them.
    #[doc(hidden)]
    pub fn link_analysis_work(&self) -> (usize, usize) {
        self.links.work.get()
    }

    /// Checks that the answers kept, as an edit changed them, are the ones a fresh walk of the
    /// document gives. Debug builds only, which the tests are.
    #[cfg(debug_assertions)]
    fn assert_fresh(&self, path: &[String], held: &Held, detail: &str) {
        let mut fresh = Held::default();
        let mut wire = LinkAnalysisWire::default();
        with_run(self, path, |run| run.all(&mut fresh, &mut wire));
        fn same<T: PartialEq + std::fmt::Debug>(
            detail: &str,
            what: &str,
            kept: &FxHashMap<String, T>,
            fresh: &FxHashMap<String, T>,
        ) {
            let mut wrong: Vec<String> = kept
                .iter()
                .filter(|(id, v)| fresh.get(*id) != Some(*v))
                .map(|(id, v)| format!("{id}: kept {v:?}, fresh {:?}", fresh.get(id)))
                .chain(
                    fresh
                        .keys()
                        .filter(|id| !kept.contains_key(*id))
                        .map(|id| format!("{id}: missing")),
                )
                .collect();
            wrong.sort();
            assert!(
                wrong.is_empty(),
                "the kept {what} of linkAnalysis differ from fresh ones after {detail}: {:#?}",
                &wrong[..wrong.len().min(8)]
            );
        }
        same(detail, "texture links", &held.pass, &fresh.pass);
        same(detail, "outputs", &held.outputs, &fresh.outputs);
        same(detail, "frame links", &held.frame, &fresh.frame);
    }
}
