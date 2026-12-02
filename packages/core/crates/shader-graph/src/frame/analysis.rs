use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::{Cell, RefCell};
use std::iter;
use std::rc::Rc;

use super::upstream::visit_upstream;
use crate::codegen::CodegenGraph;
use crate::enums::{MATCH, MATCH_SELECTOR, WIDTH_SWITCH};
use crate::graph::{GROUP_INPUT, GraphEdge, GraphNode, NODE_GROUP, REROUTE};
use crate::nodes::{
    COMPONENT_COUNT, FALLBACK, FALLBACK_DEFAULT, FALLBACK_VALUE, TEXTURE_SIZE, TEXTURE_SIZE_LEVEL,
    VIDEO, is_video_metadata, resolve_descriptor,
};
use crate::passes::{Instance, TextureSources};
use crate::zones::{
    ITERATION_HANDLE, ITERATIONS_HANDLE, PASS_REPEAT_INPUT, REPEAT_INPUT, ZoneKind, zone_items,
    zone_kind_of,
};

/// Whether a value is the same for the whole frame, and if not, why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameResult {
    Frame,
    Texture,
    PerPixel(Rc<str>),
}

impl FrameResult {
    pub fn is_frame(&self) -> bool {
        matches!(self, Self::Frame)
    }
}

/// Why a link into an input needing a frame value is invalid.
pub const FRAME_VALUE_REQUIRED: &str = "Needs a value that's the same for the whole frame";

/// What a link does with frame values, at a group instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameLink {
    /// It carries a value that's the same for the whole frame.
    Frame,
    /// It gives a value computed per pixel to an input that needs a frame value.
    Invalid { reason: String },
}

#[cfg(test)]
const TEXTURE_REASON: &str = "A texture isn't a value.";

/// Nodes whose outputs the runtime knows before drawing, with no inputs of their own to check.
const FRAME_SOURCES: [&str; 3] = ["time", "delta", "resolution"];

fn no(reason: impl Into<String>) -> FrameResult {
    FrameResult::PerPixel(Rc::from(reason.into()))
}

/// A result and the assumed zones it depends on, by their ids. Valid once
/// `deps` is empty: until then, it holds only if each of them turns out to be
/// a frame zone.
#[derive(Clone)]
struct Entry {
    result: FrameResult,
    deps: Rc<[u32]>,
}

/// The results found for one instance, by its `Instance::id`.
#[derive(Default)]
struct Slots {
    outputs: FxHashMap<String, FxHashMap<String, Entry>>,
    zones: FxHashMap<String, Entry>,
}

type Table = FxHashMap<u32, Slots>;

fn table_get<'t>(table: &'t Table, id: u32, node: &str, handle: &str) -> Option<&'t Entry> {
    table.get(&id)?.outputs.get(node)?.get(handle)
}

fn table_insert_output(table: &mut Table, id: u32, node: &str, handle: &str, entry: Entry) {
    let outputs = &mut table.entry(id).or_default().outputs;
    match outputs.get_mut(node) {
        Some(handles) => {
            handles.insert(handle.to_owned(), entry);
        }
        None => {
            outputs
                .entry(node.to_owned())
                .or_default()
                .insert(handle.to_owned(), entry);
        }
    }
}

fn table_insert_zone(table: &mut Table, id: u32, zone: &str, entry: Entry) {
    table
        .entry(id)
        .or_default()
        .zones
        .insert(zone.to_owned(), entry);
}

/// Which values of the graph are the same for a whole frame (the *frame*
/// tier of values, computed on the CPU), per group instance. Build one per
/// graph state.
///
/// A repeat zone is first assumed to be a frame zone while what's in it is
/// computed. Those results depend on the assumption, so they're kept apart
/// (in `scratch`, with the assumptions they depend on) until each assumed zone
/// is settled: a frame zone's assumption then holds, and a refuted one drops
/// only the results that depended on it.
pub struct FrameValueAnalysis<'g> {
    graph: CodegenGraph<'g>,
    sources: Rc<TextureSources<'g>>,
    memo: RefCell<Table>,
    scratch: RefCell<Table>,
    /// The assumption id of each (instance, zone) assumed to be a frame zone.
    assuming: RefCell<FxHashMap<(u32, String), u32>>,
    next_assumption: Cell<u32>,
    /// The assumptions each result being computed depends on, innermost last.
    deps: RefCell<Vec<Vec<u32>>>,
    /// (instance, node, handle) outputs being computed, so a cycle ends.
    visiting: RefCell<FxHashSet<(u32, String, String)>>,
}

impl<'g> FrameValueAnalysis<'g> {
    pub fn new(graph: CodegenGraph<'g>, sources: Rc<TextureSources<'g>>) -> Self {
        Self {
            graph,
            sources,
            memo: RefCell::default(),
            scratch: RefCell::default(),
            assuming: RefCell::default(),
            next_assumption: Cell::new(0),
            deps: RefCell::default(),
            visiting: RefCell::default(),
        }
    }

    /// An analysis with texture sources of its own.
    pub fn of(graph: CodegenGraph<'g>) -> Self {
        Self::new(graph, Rc::new(TextureSources::new(graph)))
    }

    /// Whether an output of a node of the document computed at `path` is a frame value.
    pub fn is_frame_value(&self, path: &[String], node: &str, handle: &str) -> bool {
        self.output(path, node, handle).is_frame()
    }

    /// Why an output isn't a frame value, if it isn't.
    #[cfg(test)]
    pub(crate) fn reason(&self, path: &[String], node: &str, handle: &str) -> Option<String> {
        match self.output(path, node, handle) {
            FrameResult::Frame => None,
            FrameResult::Texture => Some(TEXTURE_REASON.to_owned()),
            FrameResult::PerPixel(reason) => Some(reason.to_string()),
        }
    }

    /// What `edge`, of the document computed at `path`, does with frame values, if anything.
    pub fn link(&self, path: &[String], edge: &GraphEdge) -> Option<FrameLink> {
        let instance = self.sources.instance(path)?;
        let target = instance.doc.node(&edge.target)?;
        match self.output_in(&instance, &edge.source, &edge.source_handle) {
            FrameResult::Frame => Some(FrameLink::Frame),
            FrameResult::Texture => None,
            FrameResult::PerPixel(reason) => {
                let descriptor = resolve_descriptor(target, self.graph.project);
                let input = descriptor
                    .inputs
                    .iter()
                    .find(|i| i.id == edge.target_handle)?;
                input.frame.then(|| FrameLink::Invalid {
                    reason: format!("{FRAME_VALUE_REQUIRED}: {}.", reason.trim_end_matches('.')),
                })
            }
        }
    }

    /// Whether `edge` is refused: it gives a per-pixel value to an input that needs a frame value,
    /// so the input keeps its stored value.
    pub fn is_refused(&self, path: &[String], edge: &GraphEdge) -> bool {
        self.sources
            .instance(path)
            .is_some_and(|instance| self.is_refused_in(&instance, edge))
    }

    /// `is_refused` for an edge of an instance already looked up.
    pub fn is_refused_in(&self, instance: &Rc<Instance<'g>>, edge: &GraphEdge) -> bool {
        match self.output_in(instance, &edge.source, &edge.source_handle) {
            FrameResult::PerPixel(_) => {
                self.needs_frame_value(instance, &edge.target, &edge.target_handle)
            }
            FrameResult::Frame | FrameResult::Texture => false,
        }
    }

    /// Whether what a node's input reads is a frame value: an unlinked one is.
    #[cfg(test)]
    pub(crate) fn is_frame_input(&self, path: &[String], node: &str, input: &str) -> bool {
        self.sources
            .instance(path)
            .is_none_or(|instance| self.input_in(&instance, node, input).is_frame())
    }

    /// The inputs of a node of the document computed at `path` its value
    /// depends on: those a Match, Width Switch or Fallback doesn't pick are
    /// left out, as is whatever a Component Count reads (only its type).
    pub fn inputs_read(&self, path: &[String], node_id: &str) -> Vec<String> {
        let Some(instance) = self.sources.instance(path) else {
            return Vec::new();
        };
        let Some(node) = instance.doc.node(node_id) else {
            return Vec::new();
        };
        let ids: Vec<String> = self
            .graph
            .resolver
            .resolve(self.graph.project, node, &instance.bindings)
            .resolved_inputs
            .iter()
            .map(|i| i.id.clone())
            .collect();
        match node.node_type.as_str() {
            MATCH => {
                let picked = self
                    .sources
                    .with_enums(&instance, |e| e.matched_case(node_id, &instance.constants));
                // The CPU closure picks its case by the selector, so the selector is read too.
                picked.map_or(ids, |p| vec![MATCH_SELECTOR.to_owned(), p])
            }
            WIDTH_SWITCH => {
                let picked = self
                    .sources
                    .with_enums(&instance, |e| e.width_case(node_id));
                picked.map_or(ids, |p| vec![p])
            }
            COMPONENT_COUNT => Vec::new(),
            FALLBACK => vec![
                if self.is_present(path, node_id, FALLBACK_VALUE) {
                    FALLBACK_VALUE
                } else {
                    FALLBACK_DEFAULT
                }
                .to_owned(),
            ],
            _ => ids,
        }
    }

    /// Whether an input is given a value: a link from a group input unlinked
    /// where the group is used gives none, through any reroutes.
    fn is_present(&self, path: &[String], node_id: &str, input_id: &str) -> bool {
        let mut path = path.to_vec();
        let mut node = node_id.to_owned();
        let mut input = input_id.to_owned();
        loop {
            let Some(instance) = self.sources.instance(&path) else {
                return false;
            };
            let is_reroute = |id: &str| instance.doc.node(id).is_some_and(|n| n.is(REROUTE));
            let linked_from = |id: &str, handle: &str| {
                instance
                    .edges_into(id)
                    .find(|e| e.target_handle == handle)
                    .map(|e| (e.source.clone(), e.source_handle.clone()))
            };
            let mut edge = linked_from(&node, &input);
            while let Some(source) = edge
                .as_ref()
                .map(|(s, _)| s.clone())
                .filter(|s| is_reroute(s))
            {
                edge = linked_from(&source, "in");
            }
            let Some((source, source_handle)) = edge else {
                return false;
            };
            if !instance
                .doc
                .node(&source)
                .is_some_and(|n| n.is(GROUP_INPUT))
            {
                return true;
            }
            let Some((parent, outer)) = path.split_last() else {
                return false;
            };
            let (parent, outer) = (parent.clone(), outer.to_vec());
            path = outer;
            node = parent;
            input = source_handle;
        }
    }

    fn output(&self, path: &[String], node_id: &str, handle: &str) -> FrameResult {
        match self.sources.instance(path) {
            Some(instance) => self.output_in(&instance, node_id, handle),
            None => no("Nothing gives this value."),
        }
    }

    fn input_in(
        &self,
        instance: &Rc<Instance<'g>>,
        node_id: &str,
        input_id: &str,
    ) -> FrameResult {
        for edge in instance
            .edges_into(node_id)
            .filter(|e| e.target_handle == input_id)
        {
            let result = self.output_in(instance, &edge.source, &edge.source_handle);
            // A refused link gives nothing: the input has its stored value.
            if !result.is_frame() {
                return if self.needs_frame_value(instance, node_id, input_id) {
                    FrameResult::Frame
                } else {
                    result
                };
            }
        }
        FrameResult::Frame
    }

    fn needs_frame_value(&self, instance: &Instance<'g>, node_id: &str, input_id: &str) -> bool {
        let Some(node) = instance.doc.node(node_id) else {
            return false;
        };
        resolve_descriptor(node, self.graph.project)
            .inputs
            .iter()
            .any(|i| i.id == input_id && i.frame)
    }

    /// The memoised entry of an output, if it's known: valid, or found under assumptions.
    fn known(&self, id: u32, node_id: &str, handle: &str) -> Option<Entry> {
        let found = table_get(&self.memo.borrow(), id, node_id, handle).cloned();
        found.or_else(|| table_get(&self.scratch.borrow(), id, node_id, handle).cloned())
    }

    /// Records that the result being computed depends on assumption `id`.
    fn depend_on(&self, id: u32) {
        if let Some(top) = self.deps.borrow_mut().last_mut()
            && !top.contains(&id)
        {
            top.push(id);
        }
    }

    fn depend_on_all(&self, ids: &[u32]) {
        for &id in ids {
            self.depend_on(id);
        }
    }

    fn output_in(&self, instance: &Rc<Instance<'g>>, node_id: &str, handle: &str) -> FrameResult {
        let id = instance.id;
        if let Some(entry) = self.known(id, node_id, handle) {
            self.depend_on_all(&entry.deps);
            return entry.result;
        }
        let visit_key = (id, node_id.to_owned(), handle.to_owned());
        if self.visiting.borrow().contains(&visit_key) {
            return no("It depends on its own result.");
        }
        self.visiting.borrow_mut().insert(visit_key.clone());
        self.deps.borrow_mut().push(Vec::new());
        self.warm_sources(instance, node_id);
        let result = self.compute(instance, node_id, handle);
        let deps: Rc<[u32]> = self.deps.borrow_mut().pop().unwrap_or_default().into();
        self.visiting.borrow_mut().remove(&visit_key);
        self.depend_on_all(&deps);
        self.store_output(id, node_id, handle, Entry { result: result.clone(), deps });
        result
    }

    fn store_output(&self, id: u32, node_id: &str, handle: &str, entry: Entry) {
        if entry.deps.is_empty() {
            table_insert_output(&mut self.memo.borrow_mut(), id, node_id, handle, entry);
        } else {
            table_insert_output(&mut self.scratch.borrow_mut(), id, node_id, handle, entry);
        }
    }

    /// Computes the outputs linked into a node first, so a long chain of links
    /// isn't recursed down.
    fn warm_sources(&self, instance: &Rc<Instance<'g>>, node_id: &str) {
        visit_upstream(
            node_id,
            |id: &&str| {
                instance
                    .edges_into(id)
                    .map(|e| e.source.as_str())
                    .collect()
            },
            |id: &&str| {
                instance
                    .edges_into(id)
                    .all(|e| self.known(instance.id, &e.source, &e.source_handle).is_some())
            },
            |id: &&str| {
                for e in instance.edges_into(id) {
                    self.output_in(instance, &e.source, &e.source_handle);
                }
            },
        );
    }

    fn compute(&self, instance: &Rc<Instance<'g>>, node_id: &str, handle: &str) -> FrameResult {
        let Some(node) = instance.doc.node(node_id) else {
            return no("Nothing gives this value.");
        };
        let types = self
            .graph
            .resolver
            .resolve(self.graph.project, node, &instance.bindings);
        if types
            .resolved_outputs
            .iter()
            .find(|o| o.id == handle)
            .is_some_and(|o| o.ty.is_texture())
        {
            return FrameResult::Texture;
        }
        let label = || resolve_descriptor(node, self.graph.project).label.clone();
        let ty = node.node_type.as_str();
        if FRAME_SOURCES.contains(&ty) {
            return FrameResult::Frame;
        }
        // A texture's size is known to the runtime, at the level asked for.
        if ty == TEXTURE_SIZE {
            return self.input_in(instance, node_id, TEXTURE_SIZE_LEVEL);
        }
        if ty == VIDEO {
            return if is_video_metadata(handle) {
                FrameResult::Frame
            } else {
                no(format!("{}'s frame is read per pixel.", label()))
            };
        }
        if ty == GROUP_INPUT {
            return match instance.path.split_last() {
                None => no("A group input has no value outside a group."),
                Some((_, outer)) => match self.sources.instance(outer) {
                    Some(parent) => {
                        let parent_node = instance.path.last().map_or("", String::as_str);
                        self.input_in(&parent, parent_node, handle)
                    }
                    None => FrameResult::Frame,
                },
            };
        }
        if ty == NODE_GROUP {
            return self.group_output(instance, node, handle);
        }
        // Every pixel of an iteration shares its counter.
        if ty == PASS_REPEAT_INPUT && handle == ITERATION_HANDLE {
            return FrameResult::Frame;
        }
        match zone_kind_of(ty) {
            Some(ZoneKind::Simulation) => {
                return no(format!("{} keeps a value for each pixel.", label()));
            }
            Some(ZoneKind::Repeat) => return self.zone_value(instance, node_id),
            Some(ZoneKind::Passes) | None => {}
        }
        if resolve_descriptor(node, self.graph.project).cpu.is_none() {
            return no(format!("{} is computed for each pixel.", label()));
        }
        for id in self.inputs_read(&instance.path, node_id) {
            let result = self.input_in(instance, node_id, &id);
            if !result.is_frame() {
                return result;
            }
        }
        FrameResult::Frame
    }

    fn group_output(&self, instance: &Rc<Instance<'g>>, node: &GraphNode, handle: &str) -> FrameResult {
        let Some(definition) = node
            .definition_ref()
            .and_then(|r| self.graph.project.document(r))
        else {
            return FrameResult::Frame;
        };
        let Some(output) = definition.output_node_of(handle) else {
            return FrameResult::Frame;
        };
        let inner: Vec<String> = instance
            .path
            .iter()
            .cloned()
            .chain([node.id.clone()])
            .collect();
        match self.sources.instance(&inner) {
            Some(child) => self.input_in(&child, &output.id, handle),
            None => FrameResult::Frame,
        }
    }

    /// An output of a repeat zone's boundary. A zone whose inputs and next
    /// values are all frame values runs on the CPU, and so are its outputs and
    /// what's in it, its iteration included; otherwise none of them is.
    fn zone_value(&self, instance: &Rc<Instance<'g>>, node_id: &str) -> FrameResult {
        let Some(zone) = instance
            .zones
            .zone_of_boundary
            .get(node_id)
            .and_then(|z| instance.zones.zones.get(z))
        else {
            return no("The zone isn't paired.");
        };
        let inside = instance
            .doc
            .node(node_id)
            .is_some_and(|n| n.is(REPEAT_INPUT));
        if inside {
            let assumed = self
                .assuming
                .borrow()
                .get(&(instance.id, zone.id.clone()))
                .copied();
            if let Some(id) = assumed {
                self.depend_on(id);
                return FrameResult::Frame;
            }
        }
        self.zone_result(instance, &zone.id)
    }

    fn zone_result(&self, instance: &Rc<Instance<'g>>, zone_id: &str) -> FrameResult {
        let id = instance.id;
        let known = self.known_zone(id, zone_id);
        if let Some(entry) = known {
            self.depend_on_all(&entry.deps);
            return entry.result;
        }
        let Some(zone) = instance.zones.zones.get(zone_id) else {
            return no("The zone isn't paired.");
        };
        let Some(output) = instance.doc.node(&zone.output_id) else {
            return no("The zone isn't paired.");
        };
        let items = zone_items(Some(output));
        let key = (id, zone_id.to_owned());
        // Its own final value read from inside it can never be known first.
        if self.assuming.borrow().contains_key(&key) {
            return no("It depends on its own result.");
        }
        let assumption = self.next_assumption.get();
        self.next_assumption.set(assumption + 1);
        self.assuming.borrow_mut().insert(key, assumption);
        // A node asked for from inside the zone is read again when the zone's next
        // values are, which isn't a cycle: the zone's item is assumed there.
        let outer = std::mem::take(&mut *self.visiting.borrow_mut());
        self.deps.borrow_mut().push(Vec::new());
        let mut result = FrameResult::Frame;
        let handles =
            iter::once(ITERATIONS_HANDLE.to_owned()).chain(items.iter().map(|i| i.id.clone()));
        for handle in handles {
            let read = self.input_in(instance, &zone.input_id, &handle);
            if !read.is_frame() {
                result = read;
            }
        }
        if result.is_frame() {
            for item in &items {
                let read = self.input_in(instance, &zone.output_id, &item.id);
                if !read.is_frame() {
                    result = read;
                }
            }
        }
        let mut deps = self.deps.borrow_mut().pop().unwrap_or_default();
        *self.visiting.borrow_mut() = outer;
        self.assuming.borrow_mut().remove(&(id, zone_id.to_owned()));
        deps.retain(|&d| d != assumption);
        self.settle(assumption, result.is_frame());
        self.depend_on_all(&deps);
        let entry = Entry {
            result: result.clone(),
            deps: deps.into(),
        };
        if entry.deps.is_empty() {
            table_insert_zone(&mut self.memo.borrow_mut(), id, zone_id, entry);
        } else {
            table_insert_zone(&mut self.scratch.borrow_mut(), id, zone_id, entry);
        }
        result
    }

    fn known_zone(&self, id: u32, zone_id: &str) -> Option<Entry> {
        let memo = self.memo.borrow();
        let found = memo.get(&id).and_then(|s| s.zones.get(zone_id)).cloned();
        found.or_else(|| {
            self.scratch
                .borrow()
                .get(&id)
                .and_then(|s| s.zones.get(zone_id))
                .cloned()
        })
    }

    /// Settles every result that depends on assumption `assumption`: if the zone
    /// is a frame zone the results that needed nothing else become valid, else
    /// they are dropped. Works in place, as this runs once per zone.
    fn settle(&self, assumption: u32, frame: bool) {
        let mut scratch = self.scratch.borrow_mut();
        if scratch.is_empty() {
            return;
        }
        let mut memo = self.memo.borrow_mut();
        let settle_entry = |entry: &mut Entry| -> Settled {
            if !entry.deps.contains(&assumption) {
                return Settled::Keep;
            }
            if !frame {
                return Settled::Drop;
            }
            let deps: Vec<u32> = entry
                .deps
                .iter()
                .copied()
                .filter(|&d| d != assumption)
                .collect();
            entry.deps = deps.into();
            if entry.deps.is_empty() {
                Settled::Promote
            } else {
                Settled::Keep
            }
        };
        scratch.retain(|&id, slots| {
            slots.outputs.retain(|node, handles| {
                handles.retain(|handle, entry| match settle_entry(entry) {
                    Settled::Keep => true,
                    Settled::Drop => false,
                    Settled::Promote => {
                        table_insert_output(&mut memo, id, node, handle, entry.clone());
                        false
                    }
                });
                !handles.is_empty()
            });
            slots.zones.retain(|zone, entry| match settle_entry(entry) {
                Settled::Keep => true,
                Settled::Drop => false,
                Settled::Promote => {
                    table_insert_zone(&mut memo, id, zone, entry.clone());
                    false
                }
            });
            !slots.outputs.is_empty() || !slots.zones.is_empty()
        });
    }
}

/// What settling an assumption does to a result that depended on it.
enum Settled {
    Keep,
    Drop,
    Promote,
}
