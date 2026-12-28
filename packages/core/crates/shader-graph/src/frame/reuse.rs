//! What a plan's frame compiler found, kept for the next plan: the values of
//! nodes no edit since has reached are taken from the last program rather
//! than compiled again. An edit usually changes a few nodes, and compiling
//! the frame values of a large graph is most of making its plan.
//!
//! A node's value is reused when neither it nor anything upstream of it
//! changed: its document's revisions say which nodes and links changed, and
//! a change reaches what's linked downstream, the group nodes instancing the
//! document, and the instances of a group node it reaches. Values read inside
//! loops or of texture sizes are compiled again: their steps are tied to
//! loops and textures the plan builds anew.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use indexmap::IndexMap;
use rustc_hash::{FxBuildHasher, FxHashMap, FxHasher};

use super::analysis::{CYCLE_REASON, FrameResult, Key, Table};
use super::program::{
    CompiledFrameValue, FrameInput, FrameProgram, FrameSource, FrameStep, InputFrom, StepKind,
};
use crate::assets::Asset;
use crate::codegen::{UniformId, UniformInput, UniformValue};
use crate::graph::{GraphDocument, GraphProject, ROOT_ID};
use crate::passes::{Instance, OutputTable, TextureSources};
use crate::types::{TypeBindings, WgslType};
use crate::zones::ZoneAnalysis;

type FxIndexMap<K, V> = IndexMap<K, V, FxBuildHasher>;

/// A document as a plan saw it.
pub(crate) struct DocSnap {
    born: u64,
    revision: u64,
    /// The revision the document's metadata (its handles and types) last changed at.
    meta: u64,
    /// Node positions by id.
    index: FxHashMap<String, u32>,
    /// Each link's target, by link id.
    targets: FxHashMap<String, String>,
    zones: Rc<ZoneAnalysis>,
}

impl DocSnap {
    fn of(
        doc: &GraphDocument,
        (born, revision): (u64, u64),
        meta: u64,
        zones: Rc<ZoneAnalysis>,
    ) -> Self {
        Self {
            born,
            revision,
            meta,
            index: doc
                .nodes()
                .iter()
                .enumerate()
                .map(|(i, n)| (n.id.clone(), i as u32))
                .collect(),
            targets: doc
                .edges()
                .iter()
                .map(|e| (e.id.clone(), e.target.clone()))
                .collect(),
            zones,
        }
    }
}

/// A group instance as a plan saw it.
struct InstanceSnap {
    doc: String,
    bindings: TypeBindings,
    constants: BTreeMap<String, i64>,
}

/// A plan's compiled frame values, by the instance (`Instance::id` of that
/// plan), node and handle, and what reading one again needs.
pub struct FrameReuse {
    pub(super) scopes: Vec<String>,
    pub(super) texture_size: bool,
    assets: Vec<Asset>,
    docs: FxHashMap<String, Rc<DocSnap>>,
    /// Every definition's `born` and revision.
    stamps: FxHashMap<String, Option<(u64, u64)>>,
    instances: Vec<Option<InstanceSnap>>,
    by_path: FxHashMap<Rc<[String]>, u32>,
    pub(super) memo: OutputTable<Option<CompiledFrameValue>>,
    /// The textures whose sizes the steps read, by id.
    pub(super) sized: BTreeMap<String, crate::passes::TextureSource>,
    /// The buffers whose lengths the steps read, by id.
    pub(super) buffers: BTreeMap<String, crate::passes::BufferSource>,
    /// The frame value analysis's results, by instance.
    analysis: Table,
    pub(super) dynamics: Vec<bool>,
    /// Whether each step, and every step it reads, can be read by another plan.
    pub(crate) reusable: Vec<bool>,
    /// Whether each step reads the size of a texture or the length of a buffer, which what is
    /// reusable depends on as the plan's textures and buffers do.
    reads_sizes: Vec<bool>,
    pub(super) uniforms: FxIndexMap<UniformId, UniformValue>,
    pub(super) uniform_inputs: FxIndexMap<UniformId, UniformInput>,
    /// What each step's value depends on, where the plan looked.
    pub deps: Vec<Option<Rc<crate::codegen::FrameDeps>>>,
    /// The length of the program of the last plan that reused nothing, before this.
    fresh_len: usize,
    /// Each step that is not in a loop, by `step_key`: the first, kept from plan to plan.
    same: Rc<FxHashMap<u64, u32>>,
}

/// A program reusing steps keeps those nothing reads any more, and everything that reads the
/// program pays for them. Past a quarter of a fresh program, plus this, a plan starts over,
/// which costs little more than reusing.
const STEPS_LEFT: usize = 256;

/// The parts of a plan's frame compiler kept for the next one.
pub(super) struct Kept {
    pub sized: BTreeMap<String, crate::passes::TextureSource>,
    pub buffers: BTreeMap<String, crate::passes::BufferSource>,
    pub memo: OutputTable<Option<CompiledFrameValue>>,
    pub analysis: Table,
    pub dynamics: Vec<bool>,
    pub uniforms: FxIndexMap<UniformId, UniformValue>,
    pub uniform_inputs: FxIndexMap<UniformId, UniformInput>,
}

impl FrameReuse {
    /// What `kept` and `program` give the next plan, which `sources` made.
    /// Documents unchanged since `previous` share its snapshots.
    pub(super) fn new(
        project: &GraphProject,
        sources: &TextureSources<'_>,
        program: &FrameProgram,
        kept: Kept,
        options: (&[String], bool),
        previous: Option<(&FrameReuse, &FrameProgram)>,
    ) -> Self {
        let known = previous.map_or(0, |(_, program)| program.steps.len());
        let (reusable, reads_sizes) = reusable_steps(program, &kept.sized, &kept.buffers, previous);
        let previous = previous.map(|(p, _)| p);
        let mut same: FxHashMap<u64, u32> =
            previous.map_or_else(FxHashMap::default, |p| (*p.same).clone());
        for (at, step) in program.steps.iter().enumerate().skip(known) {
            if step.loop_id.is_none() && !matches!(step.kind, StepKind::Repeat(_)) {
                same.entry(step_key(step)).or_insert(at as u32);
            }
        }
        let mut docs: FxHashMap<String, Rc<DocSnap>> = FxHashMap::default();
        let mut instances = Vec::new();
        let mut by_path = FxHashMap::default();
        for instance in sources.instances() {
            let Some(key) = doc_key(sources, &instance) else {
                instances.push(None);
                continue;
            };
            if !docs.contains_key(key)
                && let Some(stamp) = project.doc_stamp(key)
            {
                let zones = instance.zones.clone();
                let kept = previous
                    .and_then(|p| p.docs.get(key))
                    .filter(|d| (d.born, d.revision) == stamp && Rc::ptr_eq(&d.zones, &zones));
                let snap = match kept {
                    Some(snap) => snap.clone(),
                    None => Rc::new(DocSnap::of(
                        instance.doc,
                        stamp,
                        project.meta_revision(key).1,
                        zones,
                    )),
                };
                docs.insert(key.to_owned(), snap);
            }
            by_path.insert(instance.shared_path.clone(), instance.id);
            instances.push(Some(InstanceSnap {
                doc: key.to_owned(),
                bindings: instance.bindings.clone(),
                constants: instance.constants.clone(),
            }));
        }
        Self {
            scopes: options.0.to_vec(),
            texture_size: options.1,
            assets: project.assets.clone(),
            docs,
            stamps: project
                .definitions
                .keys()
                .map(|key| (key.clone(), project.doc_stamp(key)))
                .collect(),
            instances,
            by_path,
            reusable,
            reads_sizes,
            memo: kept.memo,
            sized: kept.sized,
            buffers: kept.buffers,
            analysis: kept.analysis,
            dynamics: kept.dynamics,
            uniforms: kept.uniforms,
            uniform_inputs: kept.uniform_inputs,
            deps: Vec::new(),
            fresh_len: previous.map_or(program.steps.len(), |p| p.fresh_len),
            same: Rc::new(same),
        }
    }

    /// Whether the plan was made with the assets `project` has now.
    pub(super) fn holds_assets_of(&self, project: &GraphProject) -> bool {
        self.assets == project.assets
    }

    /// Whether a plan for `project` made with these options can reuse anything
    /// of this, and should (`STEPS_LEFT`).
    pub(super) fn fits(
        &self,
        project: &GraphProject,
        program: &FrameProgram,
        scopes: &[String],
        texture_size: bool,
    ) -> bool {
        self.scopes == scopes
            && self.texture_size == texture_size
            && self.assets == project.assets
            && program.steps.len() <= self.fresh_len + self.fresh_len / 4 + STEPS_LEFT
            && program.names.fits(self.uniforms.len())
    }
}

/// The key of the document an instance computes.
fn doc_key<'g>(sources: &TextureSources<'g>, instance: &Instance<'g>) -> Option<&'g str> {
    match instance.parent {
        None => Some(ROOT_ID),
        Some((parent, node)) => sources
            .get(parent)
            .doc
            .nodes()
            .get(node as usize)?
            .definition_ref(),
    }
}

/// Whether a step, with what it reads, can be read by a later plan: it's in
/// no repeat zone computed on the CPU and reads none of their items (a later
/// plan builds its own loops).
fn own_reusable(step: &FrameStep) -> bool {
    let plain = |input: &FrameInput| !matches!(input.from, InputFrom::Loop { .. });
    step.loop_id.is_none()
        && match &step.kind {
            StepKind::Node(node) => node
                .inputs
                .values()
                .chain(node.operands.values().flatten())
                .chain(node.params.values())
                .all(plain),
            StepKind::Read { input, .. } => plain(input),
            StepKind::Texel { size, level } => plain(size) && level.as_ref().is_none_or(plain),
            StepKind::Repeat(_) => false,
        }
}

/// `own_reusable` of every step and of all it reads, the sizes of the
/// textures (`sized`) whose sizes it reads included: steps read only earlier ones; and whether
/// each reads such a size.
///
/// A step the earlier plan's program has too (the same one, which only its reusable steps are)
/// reads steps that are the same and reusable as well, so it is reusable unless a size it reads
/// is no longer one this plan has kept: the steps after the first that isn't are worked out
/// from their inputs.
fn reusable_steps(
    program: &FrameProgram,
    sized: &BTreeMap<String, crate::passes::TextureSource>,
    buffers: &BTreeMap<String, crate::passes::BufferSource>,
    previous: Option<(&FrameReuse, &FrameProgram)>,
) -> (Vec<bool>, Vec<bool>) {
    let mut reusable: Vec<bool> = Vec::with_capacity(program.steps.len());
    let mut sizes: Vec<bool> = Vec::with_capacity(program.steps.len());
    // Every step of the earlier plan's that this program holds so far is reusable here.
    let mut alike = true;
    for (at, step) in program.steps.iter().enumerate() {
        let same_as_before = previous.filter(|(_, earlier)| {
            earlier
                .steps
                .get(at)
                .is_some_and(|before| Rc::ptr_eq(before, step))
        });
        if let Some((earlier, _)) = same_as_before
            && alike
            && !earlier.reads_sizes.get(at).copied().unwrap_or(true)
        {
            reusable.push(true);
            sizes.push(false);
            continue;
        }
        let earlier = |step: usize| step < at && reusable[step];
        let mut reads_sizes = false;
        let reads_ok = super::program::step_inputs(step).all(|input| match &input.from {
            InputFrom::Ref { reference } => earlier(reference.step),
            InputFrom::Source {
                source: FrameSource::TextureSize(id),
            } => {
                reads_sizes = true;
                sized.get(id).is_some_and(|texture| {
                    super::program::texture_refs(texture)
                        .iter()
                        .all(|r| earlier(r.step))
                })
            }
            InputFrom::Source {
                source: FrameSource::BufferLength(id),
            } => {
                reads_sizes = true;
                buffers.get(id).is_some_and(|buffer| match buffer.length() {
                    crate::passes::FrameArg::Frame(length) => earlier(length.step),
                    crate::passes::FrameArg::Literal(_) => true,
                })
            }
            _ => true,
        });
        let ok = reads_ok && own_reusable(step);
        if same_as_before.is_some() && !ok {
            alike = false;
        }
        reusable.push(ok);
        sizes.push(reads_sizes);
    }
    (reusable, sizes)
}

/// Whether a compiled value can be read by a later plan.
pub(super) fn value_reusable(value: &CompiledFrameValue, reusable: &[bool]) -> bool {
    match &value.input.from {
        InputFrom::Literal { .. } => true,
        InputFrom::Ref { reference } => reusable.get(reference.step).copied().unwrap_or(false),
        InputFrom::Source { .. } => true,
        InputFrom::Loop { .. } => false,
    }
}

/// Whether the zones of `doc` are those the snapshot saw, for the nodes and links both have.
/// Nodes and links added or removed since are dirty on their own account, and with them what they
/// feed. A zone's boundary appearing or going moves the nodes inside it to another zone, or
/// leaves its partner unpaired.
fn zones_alike(snap: &DocSnap, zones: &ZoneAnalysis, doc: &GraphDocument) -> bool {
    let old = &*snap.zones;
    let alike_nodes = doc.nodes().iter().all(|node| {
        let id = node.id.as_str();
        !snap.index.contains_key(id)
            || (zones.node_zone.get(id) == old.node_zone.get(id)
                && zones.zone_of_boundary.get(id) == old.zone_of_boundary.get(id)
                && zones.unpaired.contains(id) == old.unpaired.contains(id))
    });
    alike_nodes
        && doc.edges().iter().all(|edge| {
            !snap.targets.contains_key(&edge.id)
                || zones.invalid_edges.contains(&edge.id) == old.invalid_edges.contains(&edge.id)
        })
}

/// Which nodes of a document an edit since the last plan reached.
enum Dirty {
    All,
    None,
    /// By node index.
    Nodes(Vec<bool>),
}

impl Dirty {
    fn has(&self, node: usize) -> bool {
        match self {
            Self::All => true,
            Self::None => false,
            Self::Nodes(nodes) => nodes.get(node).copied().unwrap_or(true),
        }
    }
}

/// An instance of a plan matched with the earlier plan's.
struct Matched {
    old: u32,
    dirty: Rc<Dirty>,
    snap: Rc<DocSnap>,
    /// Whether the document is as it was, its nodes in the same places.
    same_order: bool,
}

/// Steps reading the runtime's values, by the source, the type read and the type converted to.
type RuntimeReads = FxHashMap<(FrameSource, WgslType, Option<WgslType>), usize>;

/// A plan reusing an earlier one's frame values: what it found out about
/// what changed, as it's asked.
pub struct Reusing<'g> {
    pub(crate) previous: &'g FrameReuse,
    pub(crate) program: &'g FrameProgram,
    /// The earlier plan's instance of each instance of this one, if it's
    /// unchanged, by `Instance::id`.
    instances: RefCell<FxHashMap<u32, Option<u32>>>,
    matched: RefCell<FxHashMap<u32, Option<Rc<Matched>>>>,
    docs: RefCell<FxHashMap<String, Rc<Dirty>>>,
    /// Whether a document, or one a group of it nests, changed.
    changed: RefCell<FxHashMap<String, bool>>,
    /// The earlier steps whose uniforms this plan registered.
    pub(crate) imported: RefCell<Vec<bool>>,
    /// The earlier plan's steps reading one of the runtime's values, by what they read, found
    /// when first asked.
    runtime_reads: RefCell<Option<RuntimeReads>>,
}

/// What tells steps apart cheaply: equal steps have the same key.
pub(super) fn step_key(step: &FrameStep) -> u64 {
    fn input(input: &FrameInput, hasher: &mut FxHasher) {
        input.ty.hash(hasher);
        match &input.from {
            InputFrom::Literal { literal } => {
                0u8.hash(hasher);
                literal.iter().for_each(|v| v.to_bits().hash(hasher));
            }
            InputFrom::Ref { reference } => {
                1u8.hash(hasher);
                reference.hash(hasher);
            }
            InputFrom::Source { source } => {
                2u8.hash(hasher);
                source.hash(hasher);
            }
            InputFrom::Loop { loop_id, item } => {
                3u8.hash(hasher);
                loop_id.hash(hasher);
                item.hash(hasher);
            }
        }
    }
    let mut hasher = FxHasher::default();
    match &step.kind {
        StepKind::Node(node) => {
            0u8.hash(&mut hasher);
            node.node_type.hash(&mut hasher);
            for (key, value) in &node.inputs {
                key.hash(&mut hasher);
                input(value, &mut hasher);
            }
            for (key, values) in &node.operands {
                key.hash(&mut hasher);
                values.iter().for_each(|v| input(v, &mut hasher));
            }
            for (key, value) in &node.params {
                key.hash(&mut hasher);
                input(value, &mut hasher);
            }
        }
        StepKind::Repeat(_) => 1u8.hash(&mut hasher),
        StepKind::Read { input: from, ty } => {
            2u8.hash(&mut hasher);
            input(from, &mut hasher);
            ty.hash(&mut hasher);
        }
        StepKind::Texel { size, level } => {
            3u8.hash(&mut hasher);
            input(size, &mut hasher);
            if let Some(level) = level {
                input(level, &mut hasher);
            }
        }
    }
    hasher.finish()
}

impl<'g> Reusing<'g> {
    /// The earlier plan's step that is `step`, if another plan can read it: a value computed
    /// again to what it was keeps its step, so what read the step is still what it read. `key` is
    /// the step's `step_key`; the step is no loop's.
    pub(super) fn same_step(&self, step: &FrameStep, key: u64, dynamic: bool) -> Option<usize> {
        let at = *self.previous.same.get(&key)? as usize;
        (self.previous.reusable.get(at).copied().unwrap_or(false)
            && *self.program.steps[at] == *step
            && self.previous.dynamics.get(at).copied() == Some(dynamic))
        .then_some(at)
    }
}

impl<'g> Reusing<'g> {
    pub(super) fn new(previous: &'g FrameReuse, program: &'g FrameProgram) -> Self {
        Self {
            previous,
            program,
            instances: RefCell::default(),
            matched: RefCell::default(),
            docs: RefCell::default(),
            changed: RefCell::default(),
            imported: RefCell::new(vec![false; program.steps.len()]),
            runtime_reads: RefCell::default(),
        }
    }

    /// The earlier plan's step reading `source` as `ty` (converted to `to`), if another plan can
    /// read it: reading the same value again would number a step the earlier plan's passes and
    /// textures don't hold, and so remake them.
    pub(super) fn runtime_read(
        &self,
        source: &FrameSource,
        ty: WgslType,
        to: Option<WgslType>,
    ) -> Option<usize> {
        if matches!(source, FrameSource::Iteration(_) | FrameSource::PassSize) {
            return None;
        }
        let mut found = self.runtime_reads.borrow_mut();
        let reads = found.get_or_insert_with(|| {
            let mut reads = FxHashMap::default();
            for (at, step) in self.program.steps.iter().enumerate() {
                if !self.previous.reusable.get(at).copied().unwrap_or(false) {
                    continue;
                }
                if let StepKind::Read {
                    input:
                        FrameInput {
                            ty,
                            from: InputFrom::Source { source },
                        },
                    ty: to,
                } = &step.kind
                    && step.loop_id.is_none()
                    && !matches!(source, FrameSource::Iteration(_) | FrameSource::PassSize)
                {
                    reads.entry((source.clone(), *ty, *to)).or_insert(at);
                }
            }
            reads
        });
        reads.get(&(source.clone(), ty, to)).copied()
    }

    /// What the earlier plan found the steps this plan starts with depend on.
    pub(super) fn deps(&self) -> Vec<Option<Rc<crate::codegen::FrameDeps>>> {
        self.previous
            .deps
            .iter()
            .zip(&self.previous.reusable)
            .map(|(deps, &reusable)| deps.clone().filter(|_| reusable))
            .collect()
    }

    /// The steps and their dynamics a plan reusing the earlier one starts
    /// with: the earlier steps, but those no later plan may read, which a
    /// step reading nothing stands in for (a loop's must not run twice).
    pub(super) fn prefix(&self) -> (Vec<Rc<FrameStep>>, Vec<bool>) {
        let inert = Rc::new(FrameStep {
            loop_id: None,
            kind: StepKind::Read {
                input: FrameInput::literal(vec![0.0], WgslType::F32),
                ty: None,
            },
        });
        let steps = self
            .program
            .steps
            .iter()
            .zip(&self.previous.reusable)
            .map(|(step, &reusable)| {
                if reusable {
                    step.clone()
                } else {
                    inert.clone()
                }
            })
            .collect();
        (steps, self.previous.dynamics.clone())
    }

    /// Whether nothing an edit since the earlier plan reached the node at `node`, so that what
    /// that plan found of it holds. Edits reach a node, from the links it has to those upstream.
    pub(crate) fn node_unchanged(
        &self,
        project: &'g GraphProject,
        sources: &TextureSources<'g>,
        instance: &Instance<'g>,
        node: usize,
    ) -> bool {
        self.matched(project, sources, instance)
            .is_some_and(|matched| !matched.dirty.has(node))
    }

    /// Whether the document of `instance` is as the earlier plan had it, down to its revision, and
    /// no edit reached any node of it, so that nothing the earlier plan found of the instance can
    /// have changed, nodes that have gone included.
    pub(crate) fn doc_identical(
        &self,
        project: &'g GraphProject,
        sources: &TextureSources<'g>,
        instance: &Instance<'g>,
    ) -> bool {
        self.matched(project, sources, instance)
            .is_some_and(|matched| matched.same_order && matches!(*matched.dirty, Dirty::None))
    }

    /// The earlier plan's value of an output, when nothing it's computed from changed.
    pub(super) fn value(
        &self,
        project: &'g GraphProject,
        sources: &TextureSources<'g>,
        instance: &Instance<'g>,
        node: usize,
        handle: &str,
    ) -> Option<&'g Option<CompiledFrameValue>> {
        let matched = self.matched(project, sources, instance)?;
        if matched.dirty.has(node) {
            return None;
        }
        let old_node = if matched.same_order {
            node
        } else {
            *matched
                .snap
                .index
                .get(&instance.doc.nodes().get(node)?.id)? as usize
        };
        let previous: &'g FrameReuse = self.previous;
        let value = previous.memo.get(matched.old, old_node, handle)?;
        match value {
            Some(v) if !value_reusable(v, &previous.reusable) => None,
            _ => Some(value),
        }
    }

    /// The earlier plan's frame value analysis of an output, when nothing it depends on changed.
    pub(super) fn analysis(
        &self,
        project: &'g GraphProject,
        sources: &TextureSources<'g>,
        instance: &Instance<'g>,
        node: usize,
        key: Key<'_>,
    ) -> Option<FrameResult> {
        let matched = self.matched(project, sources, instance)?;
        if matched.dirty.has(node) {
            return None;
        }
        let old_node = if matched.same_order {
            node
        } else {
            *matched
                .snap
                .index
                .get(&instance.doc.nodes().get(node)?.id)? as usize
        };
        let entry = self
            .previous
            .analysis
            .get(matched.old as usize)?
            .output(old_node, key)?;
        // An answer that needed its own result came from where the walk began, not from the output.
        if matches!(&entry.result, FrameResult::PerPixel(reason) if &**reason == CYCLE_REASON) {
            return None;
        }
        Some(entry.result.clone())
    }

    /// What `value` needs of an instance, found once.
    fn matched(
        &self,
        project: &'g GraphProject,
        sources: &TextureSources<'g>,
        instance: &Instance<'g>,
    ) -> Option<Rc<Matched>> {
        if let Some(known) = self.matched.borrow().get(&instance.id) {
            return known.clone();
        }
        let found = self
            .old_instance(project, sources, instance)
            .and_then(|old| {
                let key = self
                    .previous
                    .instances
                    .get(old as usize)?
                    .as_ref()?
                    .doc
                    .as_str();
                let snap = self.previous.docs.get(key)?.clone();
                Some(Rc::new(Matched {
                    old,
                    dirty: self.dirty(project, sources, key, instance.doc),
                    same_order: project.doc_stamp(key) == Some((snap.born, snap.revision)),
                    snap,
                }))
            });
        self.matched.borrow_mut().insert(instance.id, found.clone());
        found
    }

    /// The earlier plan's instance at the same path, if what it's computed
    /// with didn't change: its document and the group nodes it's inside of.
    fn old_instance(
        &self,
        project: &'g GraphProject,
        sources: &TextureSources<'g>,
        instance: &Instance<'g>,
    ) -> Option<u32> {
        if let Some(known) = self.instances.borrow().get(&instance.id) {
            return *known;
        }
        let found = self.find_old_instance(project, sources, instance);
        self.instances.borrow_mut().insert(instance.id, found);
        found
    }

    fn find_old_instance(
        &self,
        project: &'g GraphProject,
        sources: &TextureSources<'g>,
        instance: &Instance<'g>,
    ) -> Option<u32> {
        let old = *self.previous.by_path.get(instance.path.as_slice())?;
        let snap = self.previous.instances.get(old as usize)?.as_ref()?;
        let key = doc_key(sources, instance)?;
        if snap.doc != key
            || snap.bindings != instance.bindings
            || snap.constants != instance.constants
        {
            return None;
        }
        if let Some((parent, node)) = instance.parent {
            let parent = sources.get(parent);
            let parent_old = self.old_instance(project, sources, &parent)?;
            let parent_key = self
                .previous
                .instances
                .get(parent_old as usize)?
                .as_ref()?
                .doc
                .as_str();
            if self
                .dirty(project, sources, parent_key, parent.doc)
                .has(node as usize)
            {
                return None;
            }
        }
        Some(old)
    }

    /// The nodes of a document an edit reached since the earlier plan.
    fn dirty(
        &self,
        project: &'g GraphProject,
        sources: &TextureSources<'g>,
        key: &str,
        doc: &'g GraphDocument,
    ) -> Rc<Dirty> {
        if let Some(known) = self.docs.borrow().get(key) {
            return known.clone();
        }
        let dirty = Rc::new(self.find_dirty(project, sources, key, doc));
        self.docs.borrow_mut().insert(key.to_owned(), dirty.clone());
        dirty
    }

    fn find_dirty(
        &self,
        project: &'g GraphProject,
        sources: &TextureSources<'g>,
        key: &str,
        doc: &'g GraphDocument,
    ) -> Dirty {
        let (Some(snap), Some((born, revision))) =
            (self.previous.docs.get(key), project.doc_stamp(key))
        else {
            return Dirty::All;
        };
        if born != snap.born || project.meta_revision(key).1 != snap.meta {
            return Dirty::All;
        }
        let zones = sources.zones_of(doc);
        if !Rc::ptr_eq(&zones, &snap.zones) && !zones_alike(snap, &zones, doc) {
            return Dirty::All;
        }
        let nodes = doc.nodes();
        let mut seeds: Vec<usize> = Vec::new();
        if revision != snap.revision {
            for (at, node) in nodes.iter().enumerate() {
                let changed = project
                    .node_changed_at(key, &node.id)
                    .is_none_or(|rev| rev > snap.revision);
                if changed || !snap.index.contains_key(&node.id) {
                    seeds.push(at);
                }
            }
            let mut seed_id = |id: &str| {
                if let Some(at) = doc.node_index(id) {
                    seeds.push(at);
                }
            };
            for edge in doc.edges() {
                let changed = project
                    .edge_changed_at(key, &edge.id)
                    .is_none_or(|rev| rev > snap.revision);
                if changed || !snap.targets.contains_key(&edge.id) {
                    seed_id(&edge.target);
                    if let Some(old) = snap.targets.get(&edge.id) {
                        seed_id(old);
                    }
                }
            }
            for (id, target) in &snap.targets {
                if doc.edge(id).is_none() {
                    seed_id(target);
                }
            }
        }
        for (at, node) in nodes.iter().enumerate() {
            if let Some(nested) = node.definition_ref()
                && self.changed(project, nested)
            {
                seeds.push(at);
            }
        }
        let mut dirty = vec![false; nodes.len()];
        while let Some(at) = seeds.pop() {
            if std::mem::replace(&mut dirty[at], true) {
                continue;
            }
            for edge in doc.edges_from(&nodes[at].id) {
                if let Some(target) = doc.node_index(&edge.target)
                    && !dirty[target]
                {
                    seeds.push(target);
                }
            }
            // A zone's boundaries are answered from what is in the zone, with no link between.
            let id = &nodes[at].id;
            let zone = zones
                .node_zone
                .get(id)
                .and_then(|z| z.as_deref())
                .or_else(|| zones.zone_of_boundary.get(id).map(String::as_str))
                .and_then(|z| zones.zones.get(z));
            if let Some(zone) = zone {
                for boundary in [&zone.input_id, &zone.output_id] {
                    if let Some(target) = doc.node_index(boundary)
                        && !dirty[target]
                    {
                        seeds.push(target);
                    }
                }
            }
        }
        if dirty.iter().any(|&d| d) {
            Dirty::Nodes(dirty)
        } else {
            Dirty::None
        }
    }

    /// Whether a definition, or one it nests, changed since the earlier plan.
    fn changed(&self, project: &GraphProject, key: &str) -> bool {
        if let Some(&known) = self.changed.borrow().get(key) {
            return known;
        }
        // A definition nesting itself changes through itself only if it changed.
        self.changed.borrow_mut().insert(key.to_owned(), false);
        let own = self
            .previous
            .stamps
            .get(key)
            .is_none_or(|stamp| *stamp != project.doc_stamp(key));
        let changed = own
            || project.document(key).is_none_or(|doc| {
                doc.nodes()
                    .iter()
                    .filter_map(|n| n.definition_ref())
                    .any(|nested| self.changed(project, nested))
            });
        self.changed.borrow_mut().insert(key.to_owned(), changed);
        changed
    }
}
