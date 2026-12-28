use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::{Cell, OnceCell, RefCell};
use std::iter;
use std::rc::Rc;

use super::program::FrameProgram;
use super::reuse::{FrameReuse, Reusing};

use super::upstream::visit_upstream;
use crate::codegen::CodegenGraph;
use crate::enums::{MATCH, MATCH_SELECTOR, WIDTH_SWITCH};
use crate::graph::{FrameKey, GROUP_INPUT, GraphEdge, GraphNode, NODE_GROUP};
use crate::nodes::block::BLOCK_TO_FRAME;
use crate::nodes::live::{DEAD_ZONE, GAMEPAD, is_live_node};
use crate::nodes::{
    BUFFER_LENGTH, COMPONENT_COUNT, FALLBACK, FALLBACK_DEFAULT, FALLBACK_VALUE, INVOCATION,
    SAMPLE_TEXTURE, SAMPLE_TEXTURE_UV, TEXTURE_SIZE, TEXTURE_SIZE_LEVEL, VIDEO, WORKGROUP_READ,
    WORKGROUP_SHARE, frame_key, is_video_metadata, unpicked_nodes,
};
use crate::passes::{Instance, TextureSources};
use crate::types::{WgslType, is_connection_compatible};
use crate::zones::{
    ITERATION_HANDLE, ITERATIONS_HANDLE, PASS_REPEAT_INPUT, REPEAT_INPUT, ZoneKind,
    enters_compute_zone, zone_items, zone_kind_of,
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

/// Why a per-pixel value can't be linked into a compute zone from outside it.
pub const COMPUTE_PIXEL_REASON: &str =
    "A compute zone has no pixel outside it: compute it inside, from the zone's texel or uv.";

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

/// What an output that needs its own result is answered with: it holds where it was asked,
/// not for the output in general.
pub(super) const CYCLE_REASON: &str = "It depends on its own result.";

fn no(reason: impl Into<String>) -> FrameResult {
    FrameResult::PerPixel(Rc::from(reason.into()))
}

/// A result and the assumed zones it depends on, by their ids. Valid once
/// `deps` is empty: until then, it holds only if each of them turns out to be
/// a frame zone.
#[derive(Clone)]
pub(super) struct Entry {
    pub(super) result: FrameResult,
    deps: Rc<[u32]>,
}

/// A handle of a node: the index of one of its outputs, or another id.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Key<'h> {
    Output(u32),
    Other(&'h str),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum StoredKey {
    Output(u32),
    Other(Box<str>),
}

impl StoredKey {
    fn of(key: Key<'_>) -> Self {
        match key {
            Key::Output(i) => Self::Output(i),
            Key::Other(h) => Self::Other(h.into()),
        }
    }

    fn is(&self, key: Key<'_>) -> bool {
        match (self, key) {
            (Self::Output(a), Key::Output(b)) => *a == b,
            (Self::Other(a), Key::Other(b)) => &**a == b,
            _ => false,
        }
    }

    fn key(&self) -> Key<'_> {
        match self {
            Self::Output(i) => Key::Output(*i),
            Self::Other(h) => Key::Other(h),
        }
    }
}

/// The key of a node's handle in an instance, found without allocating.
fn key_of<'h>(instance: &Instance<'_>, node: usize, handle: &'h str) -> Key<'h> {
    match instance.output_index(node, handle) {
        Some(i) => Key::Output(i as u32),
        None => Key::Other(handle),
    }
}

/// The outputs being computed, so a cycle ends.
#[derive(Default)]
struct Visiting {
    outputs: rustc_hash::FxHashSet<(u32, u32, u32)>,
    others: Vec<(u32, u32, Box<str>)>,
}

impl Visiting {
    fn contains(&self, id: u32, node: u32, key: Key<'_>) -> bool {
        match key {
            Key::Output(i) => self.outputs.contains(&(id, node, i)),
            Key::Other(h) => self
                .others
                .iter()
                .any(|(a, b, k)| *a == id && *b == node && &**k == h),
        }
    }

    fn insert(&mut self, id: u32, node: u32, key: Key<'_>) {
        match key {
            Key::Output(i) => {
                self.outputs.insert((id, node, i));
            }
            Key::Other(h) => self.others.push((id, node, h.into())),
        }
    }

    fn remove(&mut self, id: u32, node: u32, key: Key<'_>) {
        match key {
            Key::Output(i) => {
                self.outputs.remove(&(id, node, i));
            }
            Key::Other(h) => {
                if let Some(at) = self
                    .others
                    .iter()
                    .position(|(a, b, k)| *a == id && *b == node && &**k == h)
                {
                    self.others.swap_remove(at);
                }
            }
        }
    }
}

/// The results found for one instance: outputs by node index, then by handle.
#[derive(Default)]
pub(super) struct Slots {
    outputs: Vec<Vec<(StoredKey, Entry)>>,
    zones: FxHashMap<String, Entry>,
}

impl Slots {
    pub(super) fn output(&self, node: usize, key: Key<'_>) -> Option<&Entry> {
        self.outputs
            .get(node)?
            .iter()
            .find(|(k, _)| k.is(key))
            .map(|(_, e)| e)
    }

    fn insert_output(&mut self, node: usize, key: Key<'_>, entry: Entry) {
        if self.outputs.len() <= node {
            self.outputs.resize_with(node + 1, Vec::new);
        }
        let handles = &mut self.outputs[node];
        match handles.iter_mut().find(|(k, _)| k.is(key)) {
            Some((_, slot)) => *slot = entry,
            None => handles.push((StoredKey::of(key), entry)),
        }
    }

    fn is_empty(&self) -> bool {
        self.zones.is_empty() && self.outputs.iter().all(Vec::is_empty)
    }
}

/// Slots by `Instance::id`.
pub(super) type Table = Vec<Slots>;

fn slots_mut(table: &mut Table, id: u32) -> &mut Slots {
    let id = id as usize;
    if table.len() <= id {
        table.resize_with(id + 1, Slots::default);
    }
    &mut table[id]
}

fn table_get<'t>(table: &'t Table, id: u32, node: usize, key: Key<'_>) -> Option<&'t Entry> {
    table.get(id as usize)?.output(node, key)
}

/// What computing an output of a group instance read from outside it: the
/// values its group inputs were given, in the order read, and what it gave.
struct Trace {
    inputs: Vec<(Rc<str>, FrameResult)>,
    result: FrameResult,
}

/// The group inputs a fresh instance's computation reads, recorded as it reads them.
struct Recording {
    instance: u32,
    inputs: Vec<(Rc<str>, FrameResult)>,
}

/// What instances of one class share (see `FrameValueAnalysis::class_of`).
type ClassKey = (usize, Vec<(String, i64)>, Vec<bool>);

/// The traces of the outputs of a class of instances, by class and output node, then by handle.
type Traces = FxHashMap<(u32, u32), Vec<(Box<str>, Vec<Trace>)>>;

/// The traces kept for one handle of an output.
fn kept<'t>(traces: &'t Traces, key: &(u32, u32), handle: &str) -> Option<&'t [Trace]> {
    traces
        .get(key)?
        .iter()
        .find(|(h, _)| &**h == handle)
        .map(|(_, kept)| &kept[..])
}

/// How many traces are kept for one output of one class of instances.
const TRACES_PER_OUTPUT: usize = 8;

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
    /// Whether `scratch` holds anything, so settling skips an empty table.
    scratch_used: Cell<bool>,
    /// The assumption id of each (instance, zone) assumed to be a frame zone.
    assuming: RefCell<FxHashMap<(u32, String), u32>>,
    next_assumption: Cell<u32>,
    /// The assumptions each result being computed depends on, innermost last.
    deps: RefCell<Vec<Vec<u32>>>,
    /// The outputs being computed, by (instance, node index), so a cycle ends.
    visiting: RefCell<Visiting>,
    /// How many outputs of each instance are being computed, zones notwithstanding.
    computing: RefCell<FxHashMap<u32, u32>>,
    /// Whether a cycle was met: results may then depend on the order they're
    /// asked in, so traces are neither kept nor replayed.
    cyclic: Cell<bool>,
    /// The class of each instance, by id: instances of one class compute alike
    /// what they're given alike (see `class_of`).
    classes: RefCell<FxHashMap<u32, u32>>,
    class_ids: RefCell<FxHashMap<ClassKey, u32>>,
    /// Traces of group outputs, by (class, output node index, handle).
    traces: RefCell<Traces>,
    recording: RefCell<Vec<Recording>>,
    /// An earlier plan's results, read where nothing they depend on changed.
    reusing: Option<Rc<Reusing<'g>>>,
    /// Whether this asks what varies between pixels, rather than what the CPU
    /// can compute: a value the GPU alone computes counts as `Frame` if it's
    /// the same wherever it's computed.
    any_pass: bool,
    /// The analysis with `any_pass`, made when first asked.
    uniform: OnceCell<Box<FrameValueAnalysis<'g>>>,
    /// The nodes each instance's settings leave out, by instance id.
    unpicked: RefCell<FxHashMap<u32, Rc<FxHashSet<String>>>>,
    /// The same, shared by the instances with the same types and picked cases.
    unpicked_shared: RefCell<FxHashMap<UnpickedKey, Rc<FxHashSet<String>>>>,
}

/// The types of an instance and the group values that pick its cases, which
/// decide the nodes its settings leave out.
type UnpickedKey = (usize, FrameKey);

/// The inputs a node's value depends on: all of them, or those listed.
pub(crate) enum Read {
    All,
    Only(Vec<String>),
}

impl<'g> FrameValueAnalysis<'g> {
    pub fn new(graph: CodegenGraph<'g>, sources: Rc<TextureSources<'g>>) -> Self {
        Self::reusing(graph, sources, None)
    }

    /// `new`, reading an earlier plan's results where nothing they depend on changed.
    pub(super) fn reusing(
        graph: CodegenGraph<'g>,
        sources: Rc<TextureSources<'g>>,
        reusing: Option<Rc<Reusing<'g>>>,
    ) -> Self {
        Self {
            any_pass: false,
            uniform: OnceCell::new(),
            unpicked: RefCell::default(),
            unpicked_shared: RefCell::default(),
            reusing,
            graph,
            sources,
            memo: RefCell::default(),
            scratch: RefCell::default(),
            scratch_used: Cell::new(false),
            assuming: RefCell::default(),
            next_assumption: Cell::new(0),
            deps: RefCell::default(),
            visiting: RefCell::default(),
            computing: RefCell::default(),
            cyclic: Cell::new(false),
            classes: RefCell::default(),
            class_ids: RefCell::default(),
            traces: RefCell::default(),
            recording: RefCell::default(),
        }
    }

    /// The results found with no assumption left, taken out.
    pub(super) fn take_results(&self) -> Table {
        std::mem::take(&mut self.memo.borrow_mut())
    }

    /// An analysis with texture sources of its own.
    pub fn of(graph: CodegenGraph<'g>) -> Self {
        Self::new(graph, TextureSources::new(graph))
    }

    /// `of`, taking what the analysis of an earlier plan (its `FrameReuse` and program) found
    /// where nothing it depends on changed since.
    pub fn after(
        graph: CodegenGraph<'g>,
        previous: Option<(&'g FrameReuse, &'g FrameProgram)>,
    ) -> Self {
        Self::after_with(graph, TextureSources::new(graph), previous)
    }

    /// `after`, with texture sources another analysis shares.
    pub fn after_with(
        graph: CodegenGraph<'g>,
        sources: Rc<TextureSources<'g>>,
        previous: Option<(&'g FrameReuse, &'g FrameProgram)>,
    ) -> Self {
        let reusing = previous
            .filter(|(reuse, _)| reuse.holds_assets_of(graph.project))
            .map(|(reuse, program)| Rc::new(Reusing::new(reuse, program)));
        Self::reusing(graph, sources, reusing)
    }

    /// Whether a value was found to depend on itself: what came of it can depend on the order
    /// the values were asked in.
    pub fn hit_cycle(&self) -> bool {
        self.cyclic.get()
    }

    /// What `edge`, of the document of `instance`, does with frame values, if anything.
    pub fn link_in(&self, instance: &Rc<Instance<'g>>, edge: &GraphEdge) -> Option<FrameLink> {
        self.link_of(instance, edge)
    }

    /// Whether an output of a node of the document computed at `path` is a frame value.
    pub fn is_frame_value(&self, path: &[String], node: &str, handle: &str) -> bool {
        self.output(path, node, handle).is_frame()
    }

    /// `is_frame_value` for a node of an instance already looked up.
    pub fn is_frame_value_in(&self, instance: &Rc<Instance<'g>>, node: &str, handle: &str) -> bool {
        self.output_in(instance, node, handle).is_frame()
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

    /// Whether an output differs between pixels. One that doesn't can be computed
    /// by any pass for itself, even where the CPU can't compute it.
    fn varies_by_pixel(
        &self,
        instance: &Rc<Instance<'g>>,
        node: Option<usize>,
        handle: &str,
    ) -> bool {
        let uniform = self.uniform.get_or_init(|| {
            let mut analysis = Self::new(self.graph, self.sources.clone());
            analysis.any_pass = true;
            Box::new(analysis)
        });
        matches!(
            uniform.output_at(instance, node, handle),
            FrameResult::PerPixel(_)
        )
    }

    /// The nodes of an instance its settings leave out, by id. Instances with the
    /// same types and the same picked cases share the result.
    fn unpicked(&self, instance: &Rc<Instance<'g>>) -> Rc<FxHashSet<String>> {
        if let Some(known) = self.unpicked.borrow().get(&instance.id) {
            return known.clone();
        }
        let key = (
            instance.shape_key(),
            frame_key(instance.doc, self.graph.project, &instance.constants),
        );
        let known = self.unpicked_shared.borrow().get(&key).cloned();
        let found = match known {
            Some(found) => found,
            None => {
                let found = Rc::new(self.sources.with_enums(instance, |enums| {
                    unpicked_nodes(instance.doc, self.graph.project, enums, &instance.constants)
                }));
                self.unpicked_shared.borrow_mut().insert(key, found.clone());
                found
            }
        };
        self.unpicked
            .borrow_mut()
            .insert(instance.id, found.clone());
        found
    }

    /// What `edge`, of the document computed at `path`, does with frame values, if anything.
    pub fn link(&self, path: &[String], edge: &GraphEdge) -> Option<FrameLink> {
        let instance = self.sources.instance(path)?;
        self.link_of(&instance, edge)
    }

    fn link_of(&self, instance: &Rc<Instance<'g>>, edge: &GraphEdge) -> Option<FrameLink> {
        let target = instance.doc.node(&edge.target)?;
        match self.output_in(instance, &edge.source, &edge.source_handle) {
            FrameResult::Frame => Some(FrameLink::Frame),
            FrameResult::Texture => None,
            FrameResult::PerPixel(_) if self.unpicked(instance).contains(&edge.target) => None,
            FrameResult::PerPixel(_) if enters_compute_zone(&instance.zones, edge) => {
                let source = instance.doc.node_index(&edge.source);
                self.varies_by_pixel(instance, source, &edge.source_handle)
                    .then(|| FrameLink::Invalid {
                        reason: COMPUTE_PIXEL_REASON.to_owned(),
                    })
            }
            FrameResult::PerPixel(reason) => {
                let descriptor = instance.descriptor(target);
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
        let Some(target) = instance.doc.node_index(&edge.target) else {
            return false;
        };
        let source = instance.doc.node_index(&edge.source);
        self.is_refused_at(instance, edge, source, target)
    }

    pub(crate) fn is_refused_at(
        &self,
        instance: &Rc<Instance<'g>>,
        edge: &GraphEdge,
        source: Option<usize>,
        target: usize,
    ) -> bool {
        match self.output_at(instance, source, &edge.source_handle) {
            FrameResult::PerPixel(_) => {
                self.needs_frame_value(instance, target, &edge.target_handle)
                    || (enters_compute_zone(&instance.zones, edge)
                        && self.varies_by_pixel(instance, source, &edge.source_handle))
            }
            FrameResult::Frame | FrameResult::Texture => false,
        }
    }

    /// Whether what a node's input reads is a frame value: an unlinked one is.
    #[cfg(test)]
    pub(crate) fn is_frame_input(&self, path: &[String], node: &str, input: &str) -> bool {
        self.sources.instance(path).is_none_or(|instance| {
            instance
                .doc
                .node_index(node)
                .is_none_or(|index| self.input_in(&instance, index, input).is_frame())
        })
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
        match self.read_by(&instance, node) {
            Read::Only(ids) => ids,
            Read::All => instance
                .types(node)
                .resolved_inputs
                .iter()
                .map(|i| i.id.clone())
                .collect(),
        }
    }

    pub(crate) fn read_by(&self, instance: &Rc<Instance<'g>>, node: &GraphNode) -> Read {
        match node.node_type.as_str() {
            MATCH => {
                let picked = self
                    .sources
                    .with_enums(instance, |e| e.matched_case(&node.id, &instance.constants));
                // The CPU closure picks its case by the selector, so the selector is read too.
                picked.map_or(Read::All, |p| {
                    Read::Only(vec![MATCH_SELECTOR.to_owned(), p])
                })
            }
            WIDTH_SWITCH => {
                let picked = self
                    .sources
                    .with_enums(instance, |e| e.width_case(&node.id));
                picked.map_or(Read::All, |p| Read::Only(vec![p]))
            }
            COMPONENT_COUNT => Read::Only(Vec::new()),
            FALLBACK => Read::Only(vec![
                if self.is_present(instance, &node.id, FALLBACK_VALUE) {
                    FALLBACK_VALUE
                } else {
                    FALLBACK_DEFAULT
                }
                .to_owned(),
            ]),
            _ => Read::All,
        }
    }

    /// Whether an input is given a value, as `given` has it.
    fn is_present(&self, instance: &Rc<Instance<'g>>, node_id: &str, input_id: &str) -> bool {
        self.sources.is_given(instance, node_id, input_id)
    }

    fn output(&self, path: &[String], node_id: &str, handle: &str) -> FrameResult {
        match self.sources.instance(path) {
            Some(instance) => self.output_in(&instance, node_id, handle),
            None => no("Nothing gives this value."),
        }
    }

    fn input_in(&self, instance: &Rc<Instance<'g>>, node: usize, input_id: &str) -> FrameResult {
        for (edge, source) in instance
            .feeds_at(node)
            .filter(|(e, _)| e.target_handle == input_id)
        {
            let mut result = self.output_at(instance, source, &edge.source_handle);
            // A pass reads a texture linked into a value input at its own pixel.
            if self.any_pass && result == FrameResult::Texture {
                result = if self.takes_resource(instance, node, input_id) {
                    FrameResult::Frame
                } else {
                    no("A texture is read per pixel here.")
                };
            }
            // A refused link gives nothing: the input has its stored value.
            if !result.is_frame() {
                return if self.needs_frame_value(instance, node, input_id) {
                    FrameResult::Frame
                } else {
                    result
                };
            }
        }
        FrameResult::Frame
    }

    fn takes_resource(&self, instance: &Instance<'g>, node: usize, input_id: &str) -> bool {
        instance.doc.nodes().get(node).is_some_and(|n| {
            instance
                .types(n)
                .input_type(input_id)
                .is_some_and(WgslType::is_resource)
        })
    }

    fn needs_frame_value(&self, instance: &Instance<'g>, node: usize, input_id: &str) -> bool {
        let Some(node) = instance.doc.nodes().get(node) else {
            return false;
        };
        instance
            .descriptor(node)
            .inputs
            .iter()
            .any(|i| i.id == input_id && i.frame)
    }

    /// The memoised result of an output, if it's known: valid, or found under assumptions. What
    /// it depends on is registered with the result being computed.
    fn known(&self, id: u32, node: usize, key: Key<'_>) -> Option<FrameResult> {
        let take = |entry: &Entry| {
            self.depend_on_all(&entry.deps);
            entry.result.clone()
        };
        if let Some(entry) = table_get(&self.memo.borrow(), id, node, key) {
            return Some(take(entry));
        }
        if !self.scratch_used.get() {
            return None;
        }
        table_get(&self.scratch.borrow(), id, node, key).map(take)
    }

    fn is_known(&self, instance: &Instance<'g>, node: usize, handle: &str) -> bool {
        let key = key_of(instance, node, handle);
        let id = instance.id;
        table_get(&self.memo.borrow(), id, node, key).is_some()
            || (self.scratch_used.get()
                && table_get(&self.scratch.borrow(), id, node, key).is_some())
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
        if ids.is_empty() {
            return;
        }
        for &id in ids {
            self.depend_on(id);
        }
    }

    fn output_in(&self, instance: &Rc<Instance<'g>>, node_id: &str, handle: &str) -> FrameResult {
        self.output_at(instance, instance.doc.node_index(node_id), handle)
    }

    pub(crate) fn output_at(
        &self,
        instance: &Rc<Instance<'g>>,
        node: Option<usize>,
        handle: &str,
    ) -> FrameResult {
        let Some(node) = node else {
            return no("Nothing gives this value.");
        };
        let id = instance.id;
        let key = key_of(instance, node, handle);
        if let Some(result) = self.known(id, node, key) {
            return result;
        }
        // A group's results are traced from what it reads of its inputs, which a reused result doesn't read.
        if let Some(reusing) = &self.reusing
            && self.recording.borrow().is_empty()
            && let Some(result) =
                reusing.analysis(self.graph.project, &self.sources, instance, node, key)
        {
            let entry = Entry {
                result: result.clone(),
                deps: Rc::from([]),
            };
            self.store_output(id, node, key, entry);
            return result;
        }
        if self.visiting.borrow().contains(id, node as u32, key) {
            self.cyclic.set(true);
            return no(CYCLE_REASON);
        }
        self.visiting.borrow_mut().insert(id, node as u32, key);
        *self.computing.borrow_mut().entry(id).or_default() += 1;
        self.deps.borrow_mut().push(Vec::new());
        self.warm_sources(instance, node);
        let result = self.compute(instance, node, handle);
        let deps: Rc<[u32]> = self.deps.borrow_mut().pop().unwrap_or_default().into();
        self.visiting.borrow_mut().remove(id, node as u32, key);
        if let Some(count) = self.computing.borrow_mut().get_mut(&id) {
            *count -= 1;
        }
        self.depend_on_all(&deps);
        self.store_output(
            id,
            node,
            key,
            Entry {
                result: result.clone(),
                deps,
            },
        );
        result
    }

    fn store_output(&self, id: u32, node: usize, key: Key<'_>, entry: Entry) {
        if entry.deps.is_empty() {
            slots_mut(&mut self.memo.borrow_mut(), id).insert_output(node, key, entry);
        } else {
            self.scratch_used.set(true);
            slots_mut(&mut self.scratch.borrow_mut(), id).insert_output(node, key, entry);
        }
    }

    /// Computes the outputs linked into a node first, so a long chain of links
    /// isn't recursed down.
    fn warm_sources(&self, instance: &Rc<Instance<'g>>, node: usize) {
        let all_known = |index: usize| {
            instance.feeds_at(index).all(|(e, source)| {
                source.is_none_or(|s| self.is_known(instance, s, &e.source_handle))
            })
        };
        // Nothing to warm when what feeds the node is warm already: the walk would visit nothing.
        if instance
            .feeds_at(node)
            .all(|(_, source)| source.is_none_or(|s| s == node || all_known(s)))
        {
            return;
        }
        visit_upstream(
            node,
            |&index: &usize, into: &mut Vec<usize>| {
                into.extend(instance.feeds_at(index).filter_map(|(_, s)| s))
            },
            |&index: &usize| all_known(index),
            |&index: &usize| {
                for (e, source) in instance.feeds_at(index) {
                    self.output_at(instance, source, &e.source_handle);
                }
            },
        );
    }

    fn compute(&self, instance: &Rc<Instance<'g>>, index: usize, handle: &str) -> FrameResult {
        let node = &instance.doc.nodes()[index];
        let types = instance.types(node);
        if types
            .resolved_outputs
            .iter()
            .find(|o| o.id == handle)
            .is_some_and(|o| o.ty.is_resource())
        {
            return FrameResult::Texture;
        }
        let label = || instance.descriptor(node).label.clone();
        let ty = node.node_type.as_str();
        if FRAME_SOURCES.contains(&ty) {
            return FrameResult::Frame;
        }
        // Where a zone is run, or which pixel is drawn, gives these their values.
        if self.any_pass {
            let varies = match ty {
                "uv" | INVOCATION | WORKGROUP_SHARE | WORKGROUP_READ => true,
                SAMPLE_TEXTURE => !self.is_present(instance, &node.id, SAMPLE_TEXTURE_UV),
                _ => false,
            };
            if varies {
                return no(format!("{} is computed for each pixel.", label()));
            }
        }
        // A Declare's components take scalars only. A link that carries more stays in
        // the shader, which refuses it: computed for the frame, it would be cut short.
        if ty == "declare"
            && instance.doc.edges_into(&node.id).any(|edge| {
                instance.doc.node(&edge.source).is_some_and(|source| {
                    let carried = instance
                        .types(source)
                        .output_handle_type(&edge.source_handle);
                    !is_connection_compatible(carried, WgslType::F32)
                })
            })
        {
            return no("A component takes a scalar.");
        }
        // A buffer's length is known to the runtime.
        if ty == BUFFER_LENGTH {
            return FrameResult::Frame;
        }
        // A texture's size is known to the runtime, at the level asked for.
        if ty == TEXTURE_SIZE {
            return self.input_in(instance, index, TEXTURE_SIZE_LEVEL);
        }
        // The host measures a live node's values and gives them once a frame. A Gamepad's dead
        // zone has to be one too.
        if is_live_node(ty) {
            return if ty == GAMEPAD {
                self.input_in(instance, index, DEAD_ZONE)
            } else {
                FrameResult::Frame
            };
        }
        // A Block to Frame's value is fed to the frame once a frame, whatever its input is.
        if ty == BLOCK_TO_FRAME && instance.parent.is_none() {
            return FrameResult::Frame;
        }
        if ty == VIDEO {
            return if is_video_metadata(handle) {
                FrameResult::Frame
            } else {
                no(format!("{}'s frame is read per pixel.", label()))
            };
        }
        if ty == GROUP_INPUT {
            return match instance.parent {
                None => no("A group input has no value outside a group."),
                Some((parent, parent_node)) => {
                    let parent = self.sources.get(parent);
                    let result = self.input_in(&parent, parent_node as usize, handle);
                    let mut recording = self.recording.borrow_mut();
                    if let Some(open) = recording
                        .iter_mut()
                        .rev()
                        .find(|r| r.instance == instance.id)
                        && !open.inputs.iter().any(|(h, _)| **h == *handle)
                    {
                        open.inputs.push((Rc::from(handle), result.clone()));
                    }
                    result
                }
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
            Some(ZoneKind::Repeat) => return self.zone_value(instance, &node.id),
            Some(ZoneKind::Compute) => {
                return no(format!("{} is computed for each pixel.", label()));
            }
            Some(ZoneKind::Passes) | None => {}
        }
        if !self.any_pass && instance.descriptor(node).cpu.is_none() {
            return no(format!("{} is computed for each pixel.", label()));
        }
        match self.read_by(instance, node) {
            Read::All => {
                for input in &types.resolved_inputs {
                    let result = self.input_in(instance, index, &input.id);
                    if !result.is_frame() {
                        return result;
                    }
                }
            }
            Read::Only(ids) => {
                for id in ids {
                    let result = self.input_in(instance, index, &id);
                    if !result.is_frame() {
                        return result;
                    }
                }
            }
        }
        FrameResult::Frame
    }

    fn group_output(
        &self,
        instance: &Rc<Instance<'g>>,
        node: &GraphNode,
        handle: &str,
    ) -> FrameResult {
        let Some(definition) = node
            .definition_ref()
            .and_then(|r| self.graph.project.document(r))
        else {
            return FrameResult::Frame;
        };
        let Some(output) = definition.output_node_of(handle) else {
            return FrameResult::Frame;
        };
        let Some(child) = self.sources.child(instance, &node.id) else {
            return FrameResult::Frame;
        };
        let Some(index) = child
            .doc
            .index_of(output)
            .or_else(|| child.doc.node_index(&output.id))
        else {
            return FrameResult::Frame;
        };
        let Some(group) = instance.doc.index_of(node) else {
            return self.input_in(&child, index, handle);
        };
        // A fresh instance computes as others of its class did when given the
        // same group inputs: their trace is replayed rather than computed again.
        let fresh = !self.cyclic.get() && self.is_fresh(child.id);
        let key = fresh.then(|| (self.class_of(&child), index as u32));
        if let Some(key) = &key
            && let Some(result) = self.replay(instance, group, key, handle)
        {
            return result;
        }
        if fresh {
            self.recording.borrow_mut().push(Recording {
                instance: child.id,
                inputs: Vec::new(),
            });
        }
        self.deps.borrow_mut().push(Vec::new());
        let result = self.input_in(&child, index, handle);
        let deps = self.deps.borrow_mut().pop().unwrap_or_default();
        self.depend_on_all(&deps);
        if let Some(key) = key {
            let recording = self.recording.borrow_mut().pop();
            if let Some(recording) = recording
                && deps.is_empty()
                && !self.cyclic.get()
            {
                let mut traces = self.traces.borrow_mut();
                let by_handle = traces.entry(key).or_default();
                let at = match by_handle.iter().position(|(h, _)| &**h == handle) {
                    Some(at) => at,
                    None => {
                        by_handle.push((handle.into(), Vec::new()));
                        by_handle.len() - 1
                    }
                };
                let kept = &mut by_handle[at].1;
                if kept.len() < TRACES_PER_OUTPUT {
                    kept.push(Trace {
                        inputs: recording.inputs,
                        result: result.clone(),
                    });
                }
            }
        }
        result
    }

    /// Whether nothing of an instance is known or being computed yet.
    fn is_fresh(&self, id: u32) -> bool {
        let empty = |table: &Table| table.get(id as usize).is_none_or(Slots::is_empty);
        empty(&self.memo.borrow())
            && (!self.scratch_used.get() || empty(&self.scratch.borrow()))
            && self.computing.borrow().get(&id).is_none_or(|&n| n == 0)
    }

    /// An instance's class: its document, bindings and known enum values, and
    /// which of its group inputs are given a value. What it computes depends
    /// on nothing else but the values its group inputs read.
    fn class_of(&self, instance: &Rc<Instance<'g>>) -> u32 {
        if let Some(&known) = self.classes.borrow().get(&instance.id) {
            return known;
        }
        let present: Vec<bool> = match instance.parent {
            Some((parent, node)) => {
                let parent = self.sources.get(parent);
                let group = &parent.doc.nodes()[node as usize].id;
                instance
                    .doc
                    .inputs
                    .iter()
                    .map(|h| self.is_present(&parent, group, &h.id))
                    .collect()
            }
            None => Vec::new(),
        };
        let constants: Vec<(String, i64)> = instance
            .constants
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        let mut ids = self.class_ids.borrow_mut();
        let next = ids.len() as u32;
        let class = *ids
            .entry((instance.shape_key(), constants, present))
            .or_insert(next);
        drop(ids);
        self.classes.borrow_mut().insert(instance.id, class);
        class
    }

    /// The result a trace of `key` gives for the group node at `group` of
    /// `instance`, if one's group inputs read what this one's do. The inputs
    /// are read in the trace's order, which is the order computing them reads
    /// them, so nothing is read that computing wouldn't.
    fn replay(
        &self,
        instance: &Rc<Instance<'g>>,
        group: usize,
        key: &(u32, u32),
        output: &str,
    ) -> Option<FrameResult> {
        let count = kept(&self.traces.borrow(), key, output).map_or(0, <[Trace]>::len);
        'traces: for t in 0..count {
            let mut read = 0;
            loop {
                let next = {
                    let traces = self.traces.borrow();
                    let trace = &kept(&traces, key, output)?[t];
                    match trace.inputs.get(read) {
                        Some((handle, expected)) => Some((handle.clone(), expected.clone())),
                        None => return Some(trace.result.clone()),
                    }
                };
                let (handle, expected) = next?;
                self.deps.borrow_mut().push(Vec::new());
                let actual = self.input_in(instance, group, &handle);
                let deps = self.deps.borrow_mut().pop().unwrap_or_default();
                self.depend_on_all(&deps);
                if !deps.is_empty() || self.cyclic.get() {
                    return None;
                }
                if actual != expected {
                    continue 'traces;
                }
                read += 1;
            }
        }
        None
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
        // A missing input reads nothing.
        let input_index = instance
            .doc
            .node_index(&zone.input_id)
            .unwrap_or(usize::MAX);
        let Some(output_index) = instance.doc.index_of(output) else {
            return no("The zone isn't paired.");
        };
        let items = zone_items(Some(output));
        let key = (id, zone_id.to_owned());
        // Its own final value read from inside it can never be known first.
        if self.assuming.borrow().contains_key(&key) {
            self.cyclic.set(true);
            return no(CYCLE_REASON);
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
            let read = self.input_in(instance, input_index, &handle);
            if !read.is_frame() {
                result = read;
            }
        }
        if result.is_frame() {
            for item in &items {
                let read = self.input_in(instance, output_index, &item.id);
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
            slots_mut(&mut self.memo.borrow_mut(), id)
                .zones
                .insert(zone_id.to_owned(), entry);
        } else {
            self.scratch_used.set(true);
            slots_mut(&mut self.scratch.borrow_mut(), id)
                .zones
                .insert(zone_id.to_owned(), entry);
        }
        result
    }

    fn known_zone(&self, id: u32, zone_id: &str) -> Option<Entry> {
        let memo = self.memo.borrow();
        let found = memo
            .get(id as usize)
            .and_then(|s| s.zones.get(zone_id))
            .cloned();
        found.or_else(|| {
            self.scratch
                .borrow()
                .get(id as usize)
                .and_then(|s| s.zones.get(zone_id))
                .cloned()
        })
    }

    /// Settles every result that depends on assumption `assumption`: if the zone
    /// is a frame zone the results that needed nothing else become valid, else
    /// they are dropped. Works in place, as this runs once per zone.
    fn settle(&self, assumption: u32, frame: bool) {
        if !self.scratch_used.get() {
            return;
        }
        let mut scratch = self.scratch.borrow_mut();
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
        for (id, slots) in scratch.iter_mut().enumerate() {
            for (node, handles) in slots.outputs.iter_mut().enumerate() {
                handles.retain_mut(|(key, entry)| match settle_entry(entry) {
                    Settled::Keep => true,
                    Settled::Drop => false,
                    Settled::Promote => {
                        slots_mut(&mut memo, id as u32).insert_output(
                            node,
                            key.key(),
                            entry.clone(),
                        );
                        false
                    }
                });
            }
            slots.zones.retain(|zone, entry| match settle_entry(entry) {
                Settled::Keep => true,
                Settled::Drop => false,
                Settled::Promote => {
                    slots_mut(&mut memo, id as u32)
                        .zones
                        .insert(zone.clone(), entry.clone());
                    false
                }
            });
        }
        if scratch.iter().all(Slots::is_empty) {
            scratch.clear();
            self.scratch_used.set(false);
        }
    }
}

/// What settling an assumption does to a result that depended on it.
enum Settled {
    Keep,
    Drop,
    Promote,
}
