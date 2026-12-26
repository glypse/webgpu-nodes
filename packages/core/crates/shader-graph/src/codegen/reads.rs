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

use super::hash::{DocIdentities, doc_digest, with_identities};
use crate::frame::{FrameCompiler, FrameRef};
use crate::graph::{GraphNode, GraphProject, NODE_GROUP, ROOT_ID};
use crate::nodes::CUSTOM_COMPUTE;
use crate::passes::{Instance, TextureSources};
use crate::types::ResolvedNodeTypes;
use crate::zones::enters_compute_zone;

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
    /// The definition a group node is of, and those it nests.
    Group = 16,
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
}

impl FrameRead {
    /// Asks again, and whether the answer is the one recorded.
    pub(super) fn holds<'g>(
        &self,
        sources: &TextureSources<'g>,
        frame: &FrameCompiler<'g>,
        found: &mut FxHashMap<usize, Option<Rc<Instance<'g>>>>,
    ) -> bool {
        let path = match self {
            Self::IsFrame { path, .. }
            | Self::AllFrame { path, .. }
            | Self::Refused { path, .. }
            | Self::MayVary { path, .. }
            | Self::Hoist { path, .. }
            | Self::Dynamic { path, .. } => path,
        };
        let check = match self {
            Self::IsFrame { .. } | Self::AllFrame { .. } => Check::FrameValues,
            Self::Refused { .. } => Check::Refusals,
            Self::MayVary { .. } => Check::Varying,
            Self::Hoist { .. } => Check::Hoists,
            Self::Dynamic { .. } => Check::Dynamics,
        };
        if off(check) {
            return true;
        }
        // The reads of one instance share its path, so the instance is found once for them all.
        let at = Rc::as_ptr(path).cast::<String>() as usize;
        let instance = found
            .entry(at)
            .or_insert_with(|| sources.instance(path))
            .clone();
        let Some(instance) = instance else {
            return false;
        };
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
            Self::Hoist { .. } | Self::Dynamic { .. } => None,
        };
        if node.is_some_and(|node| frame.node_unchanged(&instance, node)) {
            return true;
        }
        // The step a value is read from is the earlier plan's while it is kept, and the pass's
        // references register what the steps read.
        if let Self::Hoist { node, handle, .. } = self
            && let Some(at) = instance.doc.node_index(node)
            && frame.value_kept(&instance, at, handle)
        {
            return true;
        }
        match self {
            Self::IsFrame {
                node,
                handle,
                answer,
                ..
            } => frame.analysis.is_frame_value_in(&instance, node, handle) == *answer,
            Self::AllFrame {
                node,
                handles,
                answer,
                ..
            } => {
                handles
                    .iter()
                    .all(|handle| frame.analysis.is_frame_value_in(&instance, node, handle))
                    == *answer
            }
            // A link that was refused is left out as it is, and so is one that has gone.
            Self::Refused { edge, answer, .. } => match instance.doc.edge(edge) {
                Some(found) => frame.analysis.is_refused_in(&instance, found) == *answer,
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
                .is_some_and(|at| frame.input_may_vary_in(&instance, at, input) == *answer),
            Self::Hoist {
                node,
                handle,
                answer,
                ..
            } => frame.hoist_in(&instance, node, handle) == *answer,
            Self::Dynamic {
                node,
                handle,
                answer,
                ..
            } => {
                frame
                    .compile_in(&instance, node, handle)
                    .map(|value| value.dynamic)
                    == *answer
            }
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

/// The stamps of definitions, which a group node's content is part of: a
/// definition changes with the ones it nests.
#[derive(Default)]
pub struct DefStamps(RefCell<FxHashMap<String, u64>>);

impl DefStamps {
    /// A digest of a definition's and its nested definitions' revisions.
    pub(super) fn of(&self, project: &GraphProject, key: &str) -> u64 {
        if let Some(&known) = self.0.borrow().get(key) {
            return known;
        }
        let mut seen: FxHashSet<&str> = FxHashSet::default();
        let mut keys: Vec<&str> = vec![key];
        let mut order: Vec<&str> = Vec::new();
        while let Some(next) = keys.pop() {
            if !seen.insert(next) {
                continue;
            }
            order.push(next);
            if let Some(doc) = project.document(next) {
                keys.extend(doc.nodes().iter().filter_map(GraphNode::definition_ref));
            }
        }
        order.sort_unstable();
        let mut hasher = Xxh3::new();
        for key in order {
            hasher.update(key.as_bytes());
            hasher.update(&doc_digest(project, key).to_le_bytes());
        }
        let stamp = hasher.digest();
        self.0.borrow_mut().insert(key.to_owned(), stamp);
        stamp
    }
}

/// The values of a pass's uniform inputs, which its shader doesn't hold: by node, the names.
pub(super) struct Removed<'a>(FxHashMap<&'a str, Vec<&'a str>>);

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
        Self(by_node)
    }

    fn of(&self, node: &GraphNode) -> Vec<&str> {
        let Some(names) = self.0.get(node.id.as_str()) else {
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
    pub(super) frame: &'a FrameCompiler<'g>,
    pub(super) removed: &'a Removed<'a>,
    pub(super) names: &'a Names,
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
) -> NodeStamp {
    let StampEnv {
        project,
        defs,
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
            types: instance.types(node),
        };
    }
    if !off(Check::Node) {
        hasher.update(&identities.node(node, &removed.of(node)).to_le_bytes());
    }
    let zones = &instance.zones;
    if !off(Check::Links) {
        // The links codegen follows, which is the ones that are valid and not refused: the others
        // are left out as they are, so one more of them is no change.
        let refusable = node.is(NODE_GROUP) || node.is(CUSTOM_COMPUTE);
        let links = instance
            .doc
            .index_of(node)
            .into_iter()
            .flat_map(|at| instance.edges_into_at(at));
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
        hasher.update(name.as_bytes());
        hasher.update(found.unwrap_or("\u{0}").as_bytes());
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
        hasher.update(found.input_id.as_bytes());
        hasher.update(found.output_id.as_bytes());
    }
    if let Some(definition) = node.definition_ref().filter(|_| !off(Check::Group)) {
        hasher.update(&defs.of(project, definition).to_le_bytes());
    }
    NodeStamp {
        id: names.get(&node.id),
        hoisted,
        digest: hasher.digest(),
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
    ) -> Self {
        // Stamped before the memo of identities is borrowed, which stamping definitions uses too.
        for definition in ids
            .iter()
            .filter_map(|id| instance.doc.node(id))
            .filter_map(GraphNode::definition_ref)
        {
            env.defs.of(env.project, definition);
        }
        let nodes = with_identities(env.project, ROOT_ID, |identities| {
            ids.iter()
                .filter_map(|id| instance.doc.node(id))
                .map(|node| {
                    let hoisted = hoisted.contains(&node.id);
                    stamp_node(env, identities, instance, node, hoisted)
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
            || !(off(Check::Seeds) || seeds_of(&instance, &self.seed_type) == self.seeds)
        {
            return false;
        }
        for definition in self
            .nodes
            .iter()
            .filter_map(|stamp| instance.doc.node(&stamp.id))
            .filter_map(GraphNode::definition_ref)
        {
            env.defs.of(env.project, definition);
        }
        with_identities(env.project, ROOT_ID, |identities| {
            self.nodes.iter().all(|stamp| {
                let Some(at) = instance.doc.node_index(&stamp.id) else {
                    return false;
                };
                // A node no edit reached has the stamp it had: what reaches a node is its own
                // content, its links, what is upstream of it, and the definitions it calls.
                if env.frame.node_unchanged(&instance, at) {
                    return true;
                }
                let node = &instance.doc.nodes()[at];
                let now = stamp_node(env, identities, &instance, node, stamp.hoisted);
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
