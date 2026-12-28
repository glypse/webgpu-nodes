//! What a pass was generated from, recorded as the answers it was given, and
//! whether a later plan gives the same answers.
//!
//! A pass is reused when every question generating it asked of the project, the
//! analyses and the frame compiler has the answer it had then: nothing is
//! guessed from which edits happened, so an edit that changes nothing a pass
//! asked about leaves it as it was, wherever in the graph it is. See
//! "What a pass is made from" in the crate's `AGENTS.md` for the list of what
//! is asked and which record answers it.

use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
use xxhash_rust::xxh3::Xxh3;

use super::generate::find_reachable;
use super::hash::{DocIdentities, with_identities};
use crate::frame::{FrameCompiler, FrameRef};
use crate::graph::{GROUP_OUTPUT, GraphDocument, GraphNode, GraphProject, NODE_GROUP, ROOT_ID};
use crate::nodes::{CUSTOM_COMPUTE, RENDER_TEXTURE};
use crate::passes::{Instance, TextureSources};
use crate::types::{InputValue, NodeData, ResolvedNodeTypes, ScalarValue};
use crate::zones::{enters_compute_zone, is_zone_node_type};

thread_local! {
    static DISABLED_CHECKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Switches `checks` of a reused pass off on this thread, and every other one on, so that a test
/// sees an edit one catches go unseen. Nothing but a test calls this.
pub fn disable_checks(checks: &[Check]) {
    DISABLED_CHECKS.set(checks.iter().fold(0, |mask, &check| mask | check as u32));
}

/// The checks a reused pass passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    /// A node of the root: its type, group, data and sockets' values.
    Node = 1,
    /// The links into it that codegen follows: their ends.
    Links = 2,
    /// The types it resolves to.
    Types = 4,
    /// The zone it is in.
    Zone = 8,
    /// The nodes of the definition a group node is of that reach what it makes: their content.
    Group = 16,
    /// The links into those nodes, and whether the zones' rules leave them out. The zones the
    /// nodes are in follow from the nodes and these links: a node the zones give a place that
    /// its links can't leave is a link the rules leave out.
    GroupLinks = 65536,
    /// The definitions those nodes nest.
    GroupNested = 131072,
    /// The definition's inputs, outputs and their defaults.
    GroupInterface = 262144,
    /// The root's interface.
    Meta = 32,
    /// The nodes the root's reachable ones are found from.
    Seeds = 64,
    /// The textures it reads.
    Textures = 256,
    Buffers = 512,
    /// The kept state of the zones it reads.
    States = 1024,
    /// What it asked the frame compiler is frame values (`IsFrame`, `AllFrame`).
    FrameValues = 2048,
    Refusals = 4096,
    Varying = 8192,
    /// The frame references it reads from the frame block.
    Hoists = 16384,
    Dynamics = 32768,
}

/// Whether tests have switched `check` off.
pub(super) fn off(check: Check) -> bool {
    DISABLED_CHECKS.get() & check as u32 != 0
}

/// Names shared by what a plan records: a node's id or an output's handle is one allocation
/// for every question and stamp that names it.
#[derive(Default)]
pub struct Names(RefCell<FxHashSet<Rc<str>>>);

impl Names {
    pub(super) fn get(&self, name: &str) -> Rc<str> {
        if let Some(known) = self.0.borrow().get(name) {
            return known.clone();
        }
        let shared: Rc<str> = name.into();
        self.0.borrow_mut().insert(shared.clone());
        shared
    }
}

/// A question a pass's generation asked the frame compiler, and its answer.
#[derive(Clone, Debug, PartialEq)]
pub enum FrameRead {
    /// Whether an output is a frame value (`FrameValueAnalysis::is_frame_value_in`).
    IsFrame {
        path: Rc<[String]>,
        node: Rc<str>,
        handle: Rc<str>,
        answer: bool,
    },
    /// Whether every one of an output's handles is a frame value.
    AllFrame {
        path: Rc<[String]>,
        node: Rc<str>,
        handles: Vec<Rc<str>>,
        answer: bool,
    },
    /// Whether a link is refused, as `is_refused_in` says.
    Refused {
        path: Rc<[String]>,
        edge: Rc<str>,
        answer: bool,
    },
    /// Whether a group input of the node may vary with the frame (`input_may_vary_in`).
    MayVary {
        path: Rc<[String]>,
        node: Rc<str>,
        input: Rc<str>,
        answer: bool,
    },
    /// The step an output is read from in the frame block (`hoist_in`).
    Hoist {
        path: Rc<[String]>,
        node: Rc<str>,
        handle: Rc<str>,
        answer: Option<FrameRef>,
    },
    /// Whether a compiled output varies with what the runtime knows, and what it reads.
    Dynamic {
        path: Rc<[String]>,
        node: Rc<str>,
        handle: Rc<str>,
        answer: Option<bool>,
    },
    /// What deciding whether an instance hoists looked at, outside the nodes whose values it
    /// asked about: its nodes that compute on the CPU or call a group, and the links out of the
    /// first, so a node added or linked in the definition is seen.
    Scan { path: Rc<[String]>, digest: u64 },
    /// Whether a definition or one it nests holds a node that reads what changes with the frame.
    Sources {
        path: Rc<[String]>,
        definition: Rc<str>,
        answer: bool,
    },
}

/// A text in a digest, with its length first, so what follows can't be read as part of it.
fn hash_text(hasher: &mut Xxh3, text: &str) {
    hasher.update(&(text.len() as u32).to_le_bytes());
    hasher.update(text.as_bytes());
}

/// An input's value in a digest: what kind it is, and each number by its bits, so two values
/// that print alike but differ (`0` and `-0`) are told apart.
fn hash_value(hasher: &mut Xxh3, value: &InputValue) {
    fn scalar(hasher: &mut Xxh3, value: Option<ScalarValue>) {
        match value {
            None => hasher.update(&[0]),
            Some(ScalarValue::Bool(b)) => hasher.update(&[1, u8::from(b)]),
            Some(ScalarValue::Num(n)) => {
                hasher.update(&[2]);
                hasher.update(&n.to_bits().to_le_bytes())
            }
        };
    }
    match value {
        InputValue::Scalar(v) => {
            hasher.update(b"s");
            scalar(hasher, Some(*v));
        }
        InputValue::Vector(v) => {
            hasher.update(b"v");
            for at in 0..4 {
                scalar(hasher, v.component(at));
            }
        }
    }
}

/// A digest of what deciding whether `instance` hoists looks at, as `hoists_own` does.
pub(super) fn scan_digest(instance: &Instance<'_>) -> u64 {
    instance.scan_digest(|| scan_digest_of(instance))
}

fn scan_digest_of(instance: &Instance<'_>) -> u64 {
    let doc = instance.doc;
    let mut hasher = Xxh3::new();
    let mut computes = vec![false; doc.nodes().len()];
    for (at, node) in doc.nodes().iter().enumerate() {
        let nested = node.definition_ref();
        let cpu = nested.is_none() && instance.descriptor(node).cpu.is_some();
        computes[at] = cpu;
        if nested.is_some() || cpu {
            hash_text(&mut hasher, &node.id);
            hash_text(&mut hasher, &node.node_type);
            hash_text(&mut hasher, nested.unwrap_or(""));
            let zone = instance
                .zones
                .node_zone
                .get(&node.id)
                .and_then(|z| z.as_deref());
            hash_text(&mut hasher, zone.unwrap_or("\u{0}"));
            hasher.update(b"|");
        }
    }
    for edge in doc.edges() {
        if doc.node_index(&edge.source).is_some_and(|at| computes[at]) {
            let target = doc.node(&edge.target).map_or("", |n| n.node_type.as_str());
            for part in [
                &edge.source,
                &edge.source_handle,
                &edge.target,
                &edge.target_handle,
            ] {
                hash_text(&mut hasher, part);
            }
            hash_text(&mut hasher, target);
        }
    }
    hasher.digest()
}

/// Whether a definition or one it nests holds a node that reads what changes with the frame.
pub(super) fn holds_frame_source(project: &GraphProject, key: &str) -> bool {
    fn walk(project: &GraphProject, key: &str, seen: &mut FxHashSet<String>) -> bool {
        if !seen.insert(key.to_owned()) {
            return false;
        }
        project.document(key).is_some_and(|doc| {
            doc.nodes().iter().any(|n| {
                super::generate::FRAME_SOURCE_TYPES.contains(&n.node_type.as_str())
                    || n.definition_ref()
                        .is_some_and(|nested| walk(project, nested, seen))
            })
        })
    }
    walk(project, key, &mut FxHashSet::default())
}

/// What asking a kept pass's questions found, for the passes asked after it in the same plan.
///
/// The instance of a path, and whether its document is as the earlier plan had it: keyed by where
/// the path is, which is the path (kept here, so the place is not another's), and so is the
/// instance it names in this plan's `TextureSources`, which nothing replaces; and the earlier
/// plan is the plan's own. Whether a definition holds a frame source: keyed by the definition, the
/// answer being a function of the project's definitions, which don't change during a plan.
#[derive(Default)]
pub struct AskedMemo<'g> {
    /// By the path's `Rc` address, the fast path: a pass's own path is asked of again and again.
    /// The `Rc` is held with the answer, so the address stays the path's.
    by_address: RefCell<FxHashMap<usize, PathAnswer<'g>>>,
    /// By the path's content: passes made from different plans hold equal paths in different `Rc`s.
    by_content: RefCell<FxHashMap<Rc<[String]>, Rc<AskedInstance<'g>>>>,
    /// The last path asked about, which the next question mostly is of too. Its `Rc` is held, so
    /// `Rc::ptr_eq` is a sure answer.
    last: RefCell<Option<PathAnswer<'g>>>,
    sourced: RefCell<FxHashMap<Rc<str>, bool>>,
}

/// A path asked about, held with the answer for it.
type PathAnswer<'g> = (Rc<[String]>, Rc<AskedInstance<'g>>);

/// An instance a kept pass asked about.
pub(super) struct AskedInstance<'g> {
    /// The path asked for, which keeps its place from being another's.
    _path: Rc<[String]>,
    pub(super) instance: Option<Rc<Instance<'g>>>,
    /// Whether its document is as the earlier plan had it, and no edit reached it
    /// (`FrameCompiler::doc_identical`): what the plan found of it holds.
    pub(super) identical: bool,
}

impl<'g> AskedMemo<'g> {
    pub(super) fn instance(
        &self,
        sources: &TextureSources<'g>,
        frame: &FrameCompiler<'g>,
        path: &Rc<[String]>,
    ) -> Rc<AskedInstance<'g>> {
        if let Some((last, known)) = &*self.last.borrow()
            && Rc::ptr_eq(last, path)
        {
            return known.clone();
        }
        let address = Rc::as_ptr(path).cast::<String>() as usize;
        if let Some((_, known)) = self.by_address.borrow().get(&address) {
            let known = known.clone();
            *self.last.borrow_mut() = Some((path.clone(), known.clone()));
            return known;
        }
        let known = self.by_content.borrow().get(&path[..]).cloned();
        if let Some(known) = known {
            self.by_address
                .borrow_mut()
                .insert(address, (path.clone(), known.clone()));
            *self.last.borrow_mut() = Some((path.clone(), known.clone()));
            return known;
        }
        let instance = sources.instance(path);
        let identical = instance
            .as_ref()
            .is_some_and(|instance| frame.doc_identical(instance));
        let found = Rc::new(AskedInstance {
            _path: path.clone(),
            instance,
            identical,
        });
        self.by_content
            .borrow_mut()
            .insert(path.clone(), found.clone());
        self.by_address
            .borrow_mut()
            .insert(address, (path.clone(), found.clone()));
        *self.last.borrow_mut() = Some((path.clone(), found.clone()));
        found
    }

    fn holds_frame_source(&self, project: &GraphProject, definition: &Rc<str>) -> bool {
        if let Some(&known) = self.sourced.borrow().get(definition) {
            return known;
        }
        let answer = holds_frame_source(project, definition);
        self.sourced.borrow_mut().insert(definition.clone(), answer);
        answer
    }
}

impl FrameRead {
    /// Asks again, and whether the answer is the one recorded.
    pub(super) fn holds<'g>(
        &self,
        sources: &TextureSources<'g>,
        frame: &FrameCompiler<'g>,
        asked: &AskedMemo<'g>,
    ) -> bool {
        let path = match self {
            Self::IsFrame { path, .. }
            | Self::AllFrame { path, .. }
            | Self::Refused { path, .. }
            | Self::MayVary { path, .. }
            | Self::Hoist { path, .. }
            | Self::Dynamic { path, .. }
            | Self::Scan { path, .. }
            | Self::Sources { path, .. } => path,
        };
        let check = match self {
            Self::IsFrame { .. } | Self::AllFrame { .. } => Check::FrameValues,
            Self::Refused { .. } => Check::Refusals,
            Self::MayVary { .. } => Check::Varying,
            Self::Hoist { .. } | Self::Scan { .. } | Self::Sources { .. } => Check::Hoists,
            Self::Dynamic { .. } => Check::Dynamics,
        };
        if off(check) {
            return true;
        }
        // The reads of one instance share its path, so the instance is found once for them all.
        let found = asked.instance(sources, frame, path);
        let Some(instance) = &found.instance else {
            return false;
        };
        // Nothing the earlier plan found of an instance whose document is as it was, with
        // nothing reached by an edit and the same context, can have changed: the answers of the
        // analyses, what deciding whether it hoists looked at, and the values it compiled. The
        // steps a hoisted value is read from are checked at the end, as the pass's references
        // (`FrameCompiler::reuse_refs`), which also register what the steps read.
        if found.identical {
            return true;
        }
        // What the earlier plan found of a node no edit has reached is what this would find.
        // Values are asked again whatever: asking registers the uniforms and sizes they read.
        let node = match self {
            Self::IsFrame { node, .. }
            | Self::AllFrame { node, .. }
            | Self::MayVary { node, .. } => instance.doc.node_index(node),
            Self::Refused { edge, .. } => instance
                .doc
                .edge(edge)
                .and_then(|edge| instance.doc.node_index(&edge.target)),
            Self::Hoist { .. }
            | Self::Dynamic { .. }
            | Self::Scan { .. }
            | Self::Sources { .. } => None,
        };
        if node.is_some_and(|node| frame.node_unchanged(instance, node)) {
            return true;
        }
        // The step a value is read from is the earlier plan's while it is kept, and the pass's
        // references register what the steps read.
        if let Self::Hoist { node, handle, .. } = self
            && let Some(at) = instance.doc.node_index(node)
            && frame.value_kept(instance, at, handle)
        {
            return true;
        }
        match self {
            Self::IsFrame {
                node,
                handle,
                answer,
                ..
            } => frame.analysis.is_frame_value_in(instance, node, handle) == *answer,
            Self::AllFrame {
                node,
                handles,
                answer,
                ..
            } => {
                handles
                    .iter()
                    .all(|handle| frame.analysis.is_frame_value_in(instance, node, handle))
                    == *answer
            }
            // A link that was refused is left out as it is, and so is one that has gone.
            Self::Refused { edge, answer, .. } => match instance.doc.edge(edge) {
                Some(found) => frame.analysis.is_refused_in(instance, found) == *answer,
                None => *answer,
            },
            Self::MayVary {
                node,
                input,
                answer,
                ..
            } => instance
                .doc
                .node_index(node)
                .is_some_and(|at| frame.input_may_vary_in(instance, at, input) == *answer),
            Self::Hoist {
                node,
                handle,
                answer,
                ..
            } => frame.hoist_in(instance, node, handle) == *answer,
            Self::Dynamic {
                node,
                handle,
                answer,
                ..
            } => frame.dynamic_in(instance, node, handle) == *answer,
            Self::Scan { digest, .. } => scan_digest(instance) == *digest,
            Self::Sources {
                definition, answer, ..
            } => asked.holds_frame_source(sources.project(), definition) == *answer,
        }
    }
}

/// The questions asked while generating, in groups where memoised answers were asked for
/// once and found again: a group is kept as it is and counted once.
#[derive(Clone)]
pub enum FrameLogItem {
    One(Rc<FrameRead>),
    Many(Rc<[FrameLogItem]>),
}

impl FrameRead {
    fn path(&self) -> &Rc<[String]> {
        match self {
            Self::IsFrame { path, .. }
            | Self::AllFrame { path, .. }
            | Self::Refused { path, .. }
            | Self::MayVary { path, .. }
            | Self::Hoist { path, .. }
            | Self::Dynamic { path, .. }
            | Self::Scan { path, .. }
            | Self::Sources { path, .. } => path,
        }
    }

    fn path_mut(&mut self) -> &mut Rc<[String]> {
        match self {
            Self::IsFrame { path, .. }
            | Self::AllFrame { path, .. }
            | Self::Refused { path, .. }
            | Self::MayVary { path, .. }
            | Self::Hoist { path, .. }
            | Self::Dynamic { path, .. }
            | Self::Scan { path, .. }
            | Self::Sources { path, .. } => path,
        }
    }
}

/// What `log` asked of the instance at `from` and the instances below it, as asking the instance
/// at `to` and the ones below it: the questions another call of the same group would have asked.
/// Questions that shared a path share the path they are moved to.
pub(super) fn retarget_log(
    log: &[FrameLogItem],
    from: &[String],
    to: &Rc<[String]>,
) -> Rc<[FrameLogItem]> {
    let mut moved: FxHashMap<*const String, Rc<[String]>> = FxHashMap::default();
    retarget_items(log, from, to, &mut moved)
}

fn retarget_items(
    log: &[FrameLogItem],
    from: &[String],
    to: &Rc<[String]>,
    moved: &mut FxHashMap<*const String, Rc<[String]>>,
) -> Rc<[FrameLogItem]> {
    log.iter()
        .map(|item| retarget_item(item, from, to, moved).unwrap_or_else(|| item.clone()))
        .collect()
}

/// `item` retargeted, or `None` when nothing in it is asked of the instances at `from`.
fn retarget_item(
    item: &FrameLogItem,
    from: &[String],
    to: &Rc<[String]>,
    moved: &mut FxHashMap<*const String, Rc<[String]>>,
) -> Option<FrameLogItem> {
    match item {
        FrameLogItem::One(read) => {
            if !read.path().starts_with(from) {
                return None;
            }
            let mut read = (**read).clone();
            let path = read.path_mut();
            *path = moved
                .entry(Rc::as_ptr(path).cast::<String>())
                .or_insert_with(|| {
                    if path.len() == from.len() {
                        to.clone()
                    } else {
                        to.iter()
                            .chain(path[from.len()..].iter())
                            .cloned()
                            .collect()
                    }
                })
                .clone();
            Some(FrameLogItem::One(Rc::new(read)))
        }
        FrameLogItem::Many(group) => {
            let items: Vec<Option<FrameLogItem>> = group
                .iter()
                .map(|item| retarget_item(item, from, to, moved))
                .collect();
            if items.iter().all(Option::is_none) {
                return None;
            }
            Some(FrameLogItem::Many(
                items
                    .into_iter()
                    .zip(group.iter())
                    .map(|(moved, item)| moved.unwrap_or_else(|| item.clone()))
                    .collect(),
            ))
        }
    }
}

/// The questions of a log, each once.
pub(super) fn flatten_log(log: &[FrameLogItem]) -> Vec<Rc<FrameRead>> {
    let mut out = Vec::new();
    let mut seen_reads: FxHashSet<*const FrameRead> = FxHashSet::default();
    let mut seen_groups: FxHashSet<*const FrameLogItem> = FxHashSet::default();
    let mut stack: Vec<&[FrameLogItem]> = vec![log];
    while let Some(items) = stack.pop() {
        for item in items {
            match item {
                FrameLogItem::One(read) => {
                    if seen_reads.insert(Rc::as_ptr(read)) {
                        out.push(read.clone());
                    }
                }
                FrameLogItem::Many(group) => {
                    if seen_groups.insert(group.as_ptr()) {
                        stack.push(group);
                    }
                }
            }
        }
    }
    out
}

/// A node of the root as a pass read it: what the node is, the links into it
/// and the types and zone it has.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeStamp {
    pub id: Rc<str>,
    /// Whether the pass reads its values from the frame block rather than computing them: it
    /// is then made from the node's id and output types, and from what the frame compiler says.
    pub hoisted: bool,
    pub digest: u64,
    /// For a group node, the outputs the pass read of it; every one when `None`.
    pub reads: Option<Rc<[Rc<str>]>>,
    pub types: Rc<ResolvedNodeTypes>,
}

/// The root document as a pass read it: the nodes that reach what it computes,
/// and the nodes of its kind that seed that.
#[derive(Clone, Debug, PartialEq)]
pub struct RootRead {
    pub seed_type: String,
    pub seeds: Vec<String>,
    /// The revision the root's interface (its handles and defaults) was read at.
    pub meta: (u64, u64),
    pub nodes: Vec<NodeStamp>,
}

/// What a pass made from a call of a definition can be made from: the nodes of the definition
/// that reach what the call reads, the links into them, the zones they are in, the definitions
/// they call and the interface. A node nothing the call reads reaches, and the links between
/// such nodes, are not part of it. A call that reads some outputs reads the nodes reaching
/// those; one that goes through to a node of its own (a render texture, a zone) reads
/// everything that makes a pass.
pub struct DefShape {
    key: String,
    /// A digest of all of it but the values the nodes hold.
    structure: u64,
    /// The nodes it covers, by place in the definition.
    nodes: Vec<usize>,
    /// The shapes of the definitions those nodes call.
    nested: Vec<Rc<DefShape>>,
    /// A digest of the interface defaults, and of each covered node's values, found once: they are
    /// the same for every pass that reads the shape.
    values: std::cell::OnceCell<(u64, Vec<u64>)>,
    /// The ids of the nodes of the shape and of the shapes it nests, and a digest of all of their
    /// values: what a pass that holds none of those nodes' inputs as uniforms is made from.
    tree: std::cell::OnceCell<(FxHashSet<u64>, u64)>,
}

/// A shape and the outputs it was made for.
type ShapeOf = (Option<Rc<[Rc<str>]>>, Rc<DefShape>);

/// What a plan finds once and every pass that reads it shares: the shapes of definitions, by
/// definition and the outputs read, and the part of a root node's stamp that is the same
/// whatever pass reads it.
#[derive(Default)]
pub struct DefStamps {
    shapes: RefCell<FxHashMap<String, Vec<ShapeOf>>>,
    /// The links and zone of a node, by `Instance::id` and node index (`node_surroundings`): the
    /// frame analysis answers the same for the whole plan, and the document doesn't change in it.
    surroundings: RefCell<FxHashMap<(u32, u32), u64>>,
}

impl DefStamps {
    fn known(&self, key: &str, reads: Option<&[Rc<str>]>) -> Option<Rc<DefShape>> {
        self.shapes
            .borrow()
            .get(key)?
            .iter()
            .find(|(at, _)| at.as_deref() == reads)
            .map(|(_, shape)| shape.clone())
    }

    fn put(&self, key: &str, reads: Option<&[Rc<str>]>, shape: Rc<DefShape>) {
        let mut shapes = self.shapes.borrow_mut();
        let found = shapes.entry(key.to_owned()).or_default();
        match found.iter_mut().find(|(at, _)| at.as_deref() == reads) {
            Some((_, slot)) => *slot = shape,
            None => found.push((reads.map(Rc::from), shape)),
        }
    }

    /// The shape of what a call of `key` reading `reads` (every output when `None`) is made from.
    pub(super) fn shape(
        &self,
        project: &GraphProject,
        sources: &TextureSources<'_>,
        key: &str,
        reads: Option<&[Rc<str>]>,
    ) -> Rc<DefShape> {
        if let Some(known) = self.known(key, reads) {
            return known;
        }
        // A definition that calls itself is left out of its own shape.
        let empty = Rc::new(DefShape {
            key: key.to_owned(),
            structure: 0,
            nodes: Vec::new(),
            nested: Vec::new(),
            values: Default::default(),
            tree: Default::default(),
        });
        self.put(key, reads, empty);
        let shape = Rc::new(self.make(project, sources, key, reads));
        self.put(key, reads, shape.clone());
        shape
    }

    fn make(
        &self,
        project: &GraphProject,
        sources: &TextureSources<'_>,
        key: &str,
        reads: Option<&[Rc<str>]>,
    ) -> DefShape {
        let Some(doc) = project.document(key) else {
            return DefShape {
                key: key.to_owned(),
                structure: 0,
                nodes: Vec::new(),
                nested: Vec::new(),
                values: Default::default(),
                tree: Default::default(),
            };
        };
        let zones = sources.zone_analysis(doc);
        let (covered, linked) = made_from(doc, reads);
        let nodes: Vec<usize> = (0..covered.len()).filter(|&at| covered[at]).collect();
        let nested: Vec<Rc<DefShape>> = if off(Check::GroupNested) {
            Vec::new()
        } else {
            // The outputs of each call the covered links read, found in one walk of the links; all
            // of them where the outputs are asked for everything.
            let mut read_of: FxHashMap<&str, Vec<&str>> = FxHashMap::default();
            if reads.is_some() {
                for (edge, _) in doc
                    .edges()
                    .iter()
                    .zip(&linked)
                    .filter(|(_, linked)| **linked)
                {
                    read_of
                        .entry(edge.source.as_str())
                        .or_default()
                        .push(edge.source_handle.as_str());
                }
            }
            nodes
                .iter()
                .filter_map(|&at| {
                    let node = &doc.nodes()[at];
                    let reference = node.definition_ref()?;
                    let read: Option<Vec<Rc<str>>> = reads.map(|_| {
                        let mut read: Vec<&str> =
                            read_of.get(node.id.as_str()).cloned().unwrap_or_default();
                        read.sort_unstable();
                        read.dedup();
                        read.into_iter().map(Rc::from).collect()
                    });
                    let read = read.filter(|read| !read.is_empty());
                    Some(self.shape(project, sources, reference, read.as_deref()))
                })
                .collect()
        };
        let mut hasher = Xxh3::new();
        if !off(Check::GroupInterface) {
            serde_json::to_writer(&mut XxhWriter(&mut hasher), &(&doc.inputs, &doc.outputs))
                .expect("interface serialises");
        }
        hasher.update(b"|");
        // Whether the definition holds what its calls in a compute zone can't share a function
        // for: found over every document, so an edit anywhere in the definition can change it.
        hasher.update(&[u8::from(
            crate::zones::zone_options(project).sharing.contains(key),
        )]);
        with_identities(project, key, |identities| {
            for &at in &nodes {
                let node = &doc.nodes()[at];
                if !off(Check::Group) {
                    hasher.update(&node_structure(identities, node).to_le_bytes());
                }
            }
            hasher.update(b"|");
            if !off(Check::GroupLinks) {
                for (edge, _) in doc.edges().iter().zip(&linked).filter(|(_, r)| **r) {
                    for part in [
                        &edge.source,
                        &edge.source_handle,
                        &edge.target,
                        &edge.target_handle,
                    ] {
                        hash_text(&mut hasher, part);
                    }
                    hasher.update(&[u8::from(zones.invalid_edges.contains(&edge.id))]);
                }
            }
        });
        for shape in &nested {
            hasher.update(&shape.structure.to_le_bytes());
        }
        DefShape {
            key: key.to_owned(),
            structure: hasher.digest(),
            nodes,
            nested,
            values: Default::default(),
            tree: Default::default(),
        }
    }

    /// A digest of what a pass made from a call of the definition `shape` is of, with the values
    /// of the inputs the pass holds as uniforms (`removed`) left out.
    pub(super) fn stamp(project: &GraphProject, shape: &DefShape, removed: &Removed<'_>) -> u64 {
        let mut hasher = Xxh3::new();
        shape.hash_values(project, removed, &mut hasher);
        hasher.digest()
    }
}

/// A node id as `DefShape` tells ids apart: two ids may share a hash, which only costs speed.
fn id_hash(id: &str) -> u64 {
    let mut hasher = FxHasher::default();
    id.hash(&mut hasher);
    hasher.finish()
}

impl DefShape {
    fn hash_values(&self, project: &GraphProject, removed: &Removed<'_>, hasher: &mut Xxh3) {
        let (ids, full) = self.tree(project);
        // What a pass holds as uniforms is rarely in a group: then the digest is the one of all.
        if removed.hashes.iter().any(|id| ids.contains(id)) {
            self.hash_values_of(project, removed, hasher);
        } else {
            hasher.update(&full.to_le_bytes());
        }
    }

    /// The ids of the nodes of the shape and of the shapes it nests, as `id_hash` finds them, and
    /// the digest of all their values.
    fn tree(&self, project: &GraphProject) -> &(FxHashSet<u64>, u64) {
        self.tree.get_or_init(|| {
            let mut ids: FxHashSet<u64> = FxHashSet::default();
            if let Some(doc) = project.document(&self.key) {
                ids.extend(
                    self.nodes
                        .iter()
                        .filter_map(|&at| doc.nodes().get(at))
                        .map(|node| id_hash(&node.id)),
                );
            }
            for shape in &self.nested {
                ids.extend(shape.tree(project).0.iter().copied());
            }
            let mut hasher = Xxh3::new();
            self.hash_values_of(project, &Removed::none(), &mut hasher);
            (ids, hasher.digest())
        })
    }

    fn hash_values_of(&self, project: &GraphProject, removed: &Removed<'_>, hasher: &mut Xxh3) {
        hasher.update(&self.structure.to_le_bytes());
        let Some(doc) = project.document(&self.key) else {
            return;
        };
        let (defaults, per_node) = self.values.get_or_init(|| {
            let mut hasher = Xxh3::new();
            // A uniform input keeps its default as the value it falls back to.
            for (handle, value) in &doc.defaults {
                hash_text(&mut hasher, handle);
                hash_value(&mut hasher, value);
            }
            let defaults = hasher.digest();
            let per_node = self
                .nodes
                .iter()
                .map(|&at| {
                    let mut hasher = Xxh3::new();
                    if let Some(node) = doc.nodes().get(at) {
                        for (name, value) in &node.data.values {
                            hash_text(&mut hasher, name);
                            hash_value(&mut hasher, value);
                        }
                    }
                    hasher.digest()
                })
                .collect();
            (defaults, per_node)
        });
        if !off(Check::GroupInterface) {
            hasher.update(&defaults.to_le_bytes());
            hasher.update(b"|");
        }
        if !off(Check::Group) {
            for (&at, digest) in self.nodes.iter().zip(per_node) {
                let Some(node) = doc.nodes().get(at) else {
                    continue;
                };
                match removed.by_node.get(node.id.as_str()) {
                    None => hasher.update(&digest.to_le_bytes()),
                    Some(held) => {
                        for (name, value) in &node.data.values {
                            if !held.contains(&name.as_str()) {
                                hash_text(hasher, name);
                                hash_value(hasher, value);
                            }
                        }
                    }
                }
                hasher.update(b"|");
            }
        }
        for shape in &self.nested {
            shape.hash_values(project, removed, hasher);
        }
    }
}

/// A digest of a node without the values it holds, its label and what only the editor shows, as a
/// definition's shape sees it.
/// A node with no more than a name, a partner, settings and types is hashed as it is; the others are
/// serialised, once for each revision.
fn node_structure(identities: &mut DocIdentities<'_>, node: &GraphNode) -> u128 {
    // Every field is named, so a new one is a compile error here, to be hashed or to make the
    // node not plain.
    let NodeData {
        label: _,
        name,
        values,
        settings,
        types,
        items,
        paired_output,
        max_iterations,
        unroll,
        cases,
        curve,
        ramp,
        code,
        module,
        sockets,
        note: _,
        tint: _,
        hide_links: _,
        hide_unlinked: _,
        asset,
        playback,
    } = &node.data;
    let plain = items.is_none()
        && max_iterations.is_none()
        && unroll.is_none()
        && cases.is_none()
        && curve.is_none()
        && ramp.is_none()
        && code.is_none()
        && module.is_none()
        && sockets.is_none()
        && asset.is_none()
        && playback.is_none();
    if !plain {
        let values: Vec<&str> = values.keys().map(String::as_str).collect();
        return identities.node(node, &values);
    }
    let mut hasher = Xxh3::new();
    hash_text(&mut hasher, &node.id);
    hash_text(&mut hasher, &node.node_type);
    hash_text(&mut hasher, node.definition_ref().unwrap_or("\u{0}"));
    for text in [name, paired_output] {
        hash_text(&mut hasher, text.as_deref().unwrap_or("\u{0}"));
    }
    hasher.update(&(settings.len() as u32).to_le_bytes());
    for (key, value) in settings {
        hash_text(&mut hasher, key);
        hash_text(&mut hasher, value);
    }
    hasher.update(&(types.len() as u32).to_le_bytes());
    for (key, ty) in types {
        hash_text(&mut hasher, key);
        let mut fx = FxHasher::default();
        ty.hash(&mut fx);
        hasher.update(&fx.finish().to_le_bytes());
    }
    hasher.digest128()
}

/// Feeds a hasher what `io::Write` is given.
struct XxhWriter<'a>(&'a mut Xxh3);

impl std::io::Write for XxhWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The nodes and links of a definition a call can be made from, by place: the nodes that reach
/// the outputs it reads (every one, and what makes a pass of its own, when `reads` is `None`), and
/// the links into them.
fn made_from(doc: &GraphDocument, reads: Option<&[Rc<str>]>) -> (Vec<bool>, Vec<bool>) {
    let seeds: FxHashSet<&str> = if reads.is_some() {
        FxHashSet::default()
    } else {
        doc.nodes()
            .iter()
            .filter(|n| {
                n.is(RENDER_TEXTURE) || n.is(CUSTOM_COMPUTE) || is_zone_node_type(&n.node_type)
            })
            .map(|n| n.id.as_str())
            .collect()
    };
    let read_edge = |e: &&crate::graph::GraphEdge| {
        reads.is_none_or(|reads| {
            !doc.node(&e.target).is_some_and(|n| n.is(GROUP_OUTPUT))
                || reads.iter().any(|r| **r == *e.target_handle)
        })
    };
    let reached: FxHashSet<&str> = find_reachable(
        doc.nodes(),
        doc.edges().iter().filter(read_edge),
        GROUP_OUTPUT,
        &seeds,
        &|_| true,
    )
    .into_iter()
    .collect();
    (
        doc.nodes()
            .iter()
            .map(|n| reached.contains(n.id.as_str()))
            .collect(),
        doc.edges()
            .iter()
            .map(|e| reached.contains(e.target.as_str()) && read_edge(&e))
            .collect(),
    )
}

/// The values of a pass's uniform inputs, which its shader doesn't hold: by node, the names.
pub(super) struct Removed<'a> {
    by_node: FxHashMap<&'a str, Vec<&'a str>>,
    /// `id_hash` of each node of `by_node`.
    hashes: Vec<u64>,
}

impl<'a> Removed<'a> {
    pub(super) fn new<I>(inputs: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        let mut by_node: FxHashMap<&str, Vec<&str>> = FxHashMap::default();
        for (node, input) in inputs {
            by_node.entry(node).or_default().push(input);
        }
        for names in by_node.values_mut() {
            names.sort_unstable();
            names.dedup();
        }
        let hashes = by_node.keys().map(|id| id_hash(id)).collect();
        Self { by_node, hashes }
    }

    fn none() -> Self {
        Self {
            by_node: FxHashMap::default(),
            hashes: Vec::new(),
        }
    }

    fn of(&self, node: &GraphNode) -> Vec<&str> {
        let Some(names) = self.by_node.get(node.id.as_str()) else {
            return Vec::new();
        };
        names
            .iter()
            .copied()
            .filter(|name| node.data.values.contains_key(*name))
            .collect()
    }
}

/// What stamping nodes of the root asks of the project, the frame compiler and the pass.
pub(super) struct StampEnv<'a, 'g> {
    pub(super) project: &'a GraphProject,
    pub(super) defs: &'a DefStamps,
    pub(super) sources: &'a TextureSources<'g>,
    pub(super) frame: &'a FrameCompiler<'g>,
    pub(super) removed: &'a Removed<'a>,
    pub(super) names: &'a Names,
}

/// A digest of the links into a node and the zone it is in: what stamping it reads of them is the
/// same whichever pass reads it.
fn node_surroundings<'g>(
    frame: &FrameCompiler<'g>,
    identities: &mut DocIdentities<'_>,
    instance: &Rc<Instance<'g>>,
    node: &GraphNode,
    at: Option<usize>,
) -> u64 {
    let mut hasher = Xxh3::new();
    let zones = &instance.zones;
    if !off(Check::Links) {
        // The links codegen follows, which is the ones that are valid and not refused: the others
        // are left out as they are, so one more of them is no change.
        let refusable = node.is(NODE_GROUP) || node.is(CUSTOM_COMPUTE);
        let links = at.into_iter().flat_map(|at| instance.edges_into_at(at));
        for edge in links {
            if (refusable || enters_compute_zone(zones, edge))
                && frame.analysis.is_refused_in(instance, edge)
            {
                continue;
            }
            hasher.update(&identities.edge(edge).to_le_bytes());
        }
    }
    hasher.update(b"|");
    let mut zone = |name: &str, found: Option<&str>| {
        hash_text(&mut hasher, name);
        hash_text(&mut hasher, found.unwrap_or("\u{0}"));
    };
    // A node no zone holds is in none, whether or not the analysis lists it.
    let node_zone = zones
        .node_zone
        .get(&node.id)
        .and_then(|z| z.as_deref())
        .filter(|_| !off(Check::Zone));
    if !off(Check::Zone) {
        zone(
            "boundary",
            zones.zone_of_boundary.get(&node.id).map(String::as_str),
        );
        zone(
            "unpaired",
            zones.unpaired.contains(&node.id).then_some("unpaired"),
        );
    }
    zone("in", node_zone);
    if let Some(zone_id) = node_zone
        && let Some(found) = zones.zones.get(zone_id)
    {
        let mut fx = FxHasher::default();
        found.kind.hash(&mut fx);
        hasher.update(&fx.finish().to_le_bytes());
        hash_text(&mut hasher, &found.input_id);
        hash_text(&mut hasher, &found.output_id);
    }
    hasher.digest()
}

/// What reading a node of the root comes to: a digest of the node, the links
/// into it (those codegen follows marked), the types of what they link from
/// and the zone it is in, with the types it has.
fn stamp_node<'g>(
    env: &StampEnv<'_, 'g>,
    identities: &mut DocIdentities<'_>,
    instance: &Rc<Instance<'g>>,
    node: &GraphNode,
    hoisted: bool,
    reads: Option<&Rc<[Rc<str>]>>,
) -> NodeStamp {
    let StampEnv {
        project,
        defs,
        sources: _,
        frame,
        removed,
        names,
    } = *env;
    let mut hasher = Xxh3::new();
    if hoisted {
        return NodeStamp {
            id: names.get(&node.id),
            hoisted,
            digest: hasher.digest(),
            reads: None,
            types: instance.types(node),
        };
    }
    if !off(Check::Node) {
        hasher.update(&identities.node(node, &removed.of(node)).to_le_bytes());
    }
    let at = instance.doc.index_of(node);
    let key = at.map(|at| (instance.id, at as u32));
    let known = key.and_then(|key| defs.surroundings.borrow().get(&key).copied());
    let surroundings = match known {
        Some(known) => known,
        None => {
            let found = node_surroundings(frame, identities, instance, node, at);
            if let Some(key) = key {
                defs.surroundings.borrow_mut().insert(key, found);
            }
            found
        }
    };
    hasher.update(&surroundings.to_le_bytes());
    if let Some(definition) = node.definition_ref().filter(|_| !off(Check::Group)) {
        let shape = defs.shape(project, env.sources, definition, reads.map(|r| &**r));
        hasher.update(&DefStamps::stamp(project, &shape, removed).to_le_bytes());
    }
    NodeStamp {
        id: names.get(&node.id),
        hoisted,
        digest: hasher.digest(),
        reads: reads.cloned(),
        types: instance.types(node),
    }
}

/// Whether two nodes' types give the same outputs, which is all a pass reading a node's value
/// from the frame block knows of it.
fn same_outputs(a: &ResolvedNodeTypes, b: &ResolvedNodeTypes) -> bool {
    a.output_type == b.output_type
        && a.resolved_outputs.len() == b.resolved_outputs.len()
        && a.resolved_outputs
            .iter()
            .zip(&b.resolved_outputs)
            .all(|(x, y)| x.id == y.id && x.ty == y.ty)
}

impl RootRead {
    /// What reading `ids` of the root, which `seed_type` nodes seed, comes to.
    pub(super) fn of<'g>(
        env: &StampEnv<'_, 'g>,
        instance: &Rc<Instance<'g>>,
        seed_type: &str,
        ids: &[String],
        hoisted: &FxHashSet<String>,
        reads: &FxHashMap<String, Vec<String>>,
    ) -> Self {
        let reads: FxHashMap<&str, Rc<[Rc<str>]>> = reads
            .iter()
            .map(|(id, handles)| {
                let handles: Vec<Rc<str>> = handles.iter().map(|h| env.names.get(h)).collect();
                (id.as_str(), handles.into())
            })
            .collect();
        // Shaped before the memo of identities is borrowed, which shaping definitions uses too.
        for node in ids.iter().filter_map(|id| instance.doc.node(id)) {
            if let Some(definition) = node.definition_ref() {
                env.defs.shape(
                    env.project,
                    env.sources,
                    definition,
                    reads.get(node.id.as_str()).map(|r| &**r),
                );
            }
        }
        let nodes = with_identities(env.project, ROOT_ID, |identities| {
            ids.iter()
                .filter_map(|id| instance.doc.node(id))
                .map(|node| {
                    let hoisted = hoisted.contains(&node.id);
                    stamp_node(
                        env,
                        identities,
                        instance,
                        node,
                        hoisted,
                        reads.get(node.id.as_str()),
                    )
                })
                .collect()
        });
        Self {
            seed_type: seed_type.to_owned(),
            seeds: seeds_of(instance, seed_type),
            meta: env.project.meta_revision(ROOT_ID),
            nodes,
        }
    }

    /// Whether the root is, to what the pass read of it, as it was.
    pub(super) fn holds<'g>(&self, env: &StampEnv<'_, 'g>, sources: &TextureSources<'g>) -> bool {
        let Some(instance) = sources.instance(&[]) else {
            return false;
        };
        if !(off(Check::Meta) || env.project.meta_revision(ROOT_ID) == self.meta)
            || !(off(Check::Seeds) || seeds_are(&instance, &self.seed_type, &self.seeds))
        {
            return false;
        }
        // A node no edit reached has the stamp it had: what reaches a node is its own content, its
        // links, what is upstream of it, and the definitions it calls. Only the others are
        // stamped again, and only for them are the definitions they call shaped.
        let mut stale: Vec<(&NodeStamp, usize)> = Vec::new();
        for stamp in &self.nodes {
            let Some(at) = instance.doc.node_index(&stamp.id) else {
                return false;
            };
            if !env.frame.node_unchanged(&instance, at) {
                stale.push((stamp, at));
            }
        }
        // Shaped before the memo of identities is borrowed, which shaping definitions uses too.
        for &(stamp, at) in &stale {
            if let Some(definition) = instance.doc.nodes()[at].definition_ref() {
                env.defs
                    .shape(env.project, env.sources, definition, stamp.reads.as_deref());
            }
        }
        stale.is_empty()
            || with_identities(env.project, ROOT_ID, |identities| {
                stale.iter().all(|&(stamp, at)| {
                    let node = &instance.doc.nodes()[at];
                    let now = stamp_node(
                        env,
                        identities,
                        &instance,
                        node,
                        stamp.hoisted,
                        stamp.reads.as_ref(),
                    );
                    let same_types = if stamp.hoisted {
                        same_outputs(&now.types, &stamp.types)
                    } else {
                        Rc::ptr_eq(&now.types, &stamp.types) || *now.types == *stamp.types
                    };
                    now.digest == stamp.digest && (off(Check::Types) || same_types)
                })
            })
    }
}

/// Whether the nodes of a kind in the root are `seeds`, as `seeds_of` finds them.
fn seeds_are(instance: &Instance<'_>, seed_type: &str, seeds: &[String]) -> bool {
    if seed_type.is_empty() {
        return seeds.is_empty();
    }
    let mut found = instance.doc.nodes().iter().filter(|n| n.is(seed_type));
    seeds
        .iter()
        .all(|seed| found.next().is_some_and(|n| n.id == *seed))
        && found.next().is_none()
}

/// The nodes of a kind in the root, in document order.
fn seeds_of(instance: &Instance<'_>, seed_type: &str) -> Vec<String> {
    if seed_type.is_empty() {
        return Vec::new();
    }
    instance
        .doc
        .nodes()
        .iter()
        .filter(|n| n.is(seed_type))
        .map(|n| n.id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_are_kept_apart_by_definition_and_outputs_read() {
        let shape = |structure| {
            Rc::new(DefShape {
                key: String::new(),
                structure,
                nodes: Vec::new(),
                nested: Vec::new(),
                values: Default::default(),
                tree: Default::default(),
            })
        };
        let out = |names: &[&str]| -> Vec<Rc<str>> { names.iter().map(|n| Rc::from(*n)).collect() };
        let defs = DefStamps::default();
        defs.put("a", None, shape(1));
        defs.put("a", Some(&out(&["x"])), shape(2));
        defs.put("a", Some(&out(&["x", "y"])), shape(3));
        defs.put("b", None, shape(4));
        let at = |key, reads: Option<&[Rc<str>]>| defs.known(key, reads).map(|s| s.structure);
        assert_eq!(at("a", None), Some(1));
        assert_eq!(at("a", Some(&out(&["x"]))), Some(2));
        assert_eq!(at("a", Some(&out(&["x", "y"]))), Some(3));
        assert_eq!(at("a", Some(&out(&["y"]))), None);
        assert_eq!(at("b", None), Some(4));
        defs.put("a", None, shape(5));
        assert_eq!(at("a", None), Some(5));
    }

    #[test]
    fn texts_that_meet_in_a_digest_are_told_apart() {
        let digest = |parts: &[&str]| {
            let mut hasher = Xxh3::new();
            for part in parts {
                hash_text(&mut hasher, part);
            }
            hasher.digest()
        };
        assert_ne!(digest(&["a1", "2"]), digest(&["a", "12"]));
        assert_ne!(digest(&["ab", ""]), digest(&["a", "b"]));
    }

    #[test]
    fn what_one_call_asked_is_asked_again_of_another_calls_own_path() {
        let path =
            |parts: &[&str]| -> Rc<[String]> { parts.iter().map(|p| (*p).to_owned()).collect() };
        let read = |at: &[&str]| {
            FrameLogItem::One(Rc::new(FrameRead::IsFrame {
                path: path(at),
                node: Rc::from("n"),
                handle: Rc::from("h"),
                answer: true,
            }))
        };
        let log = [
            read(&["a"]),
            FrameLogItem::Many(Rc::from([read(&["a", "inner"]), read(&["other"])])),
        ];
        let moved = retarget_log(&log, &["a".to_owned()], &path(&["b"]));
        let paths: Vec<Vec<String>> = flatten_log(&moved)
            .iter()
            .map(|read| match &**read {
                FrameRead::IsFrame { path, .. } => path.to_vec(),
                _ => unreachable!("only IsFrame reads"),
            })
            .collect();
        assert_eq!(paths, [vec!["b"], vec!["b", "inner"], vec!["other"]]);
    }
}
