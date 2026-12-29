//! How a frame is drawn: passes in order, each reading the textures earlier
//! ones wrote (or, for a simulation's state, the previous frame's), the last
//! drawing the frame. Repeat Passes zones are loops of passes.

use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Range;
use std::rc::Rc;

use indexmap::IndexMap;

/// An `IndexMap` with the fast hasher: its keys are ours, not an attacker's.
type FxIndexMap<K, V> = IndexMap<K, V, rustc_hash::FxBuildHasher>;

use super::dependencies::DepsCache;
use super::generate::{
    CodegenError, CodegenGraph, CustomRefusal, PassReads, PlanMemo, ShaderOptions, ShaderSource,
    TextureRead, UnrollRefusal, generate_shader_with,
};
use super::literals::{UniformInput, UniformValue};
use super::program::{BufferAccess, ComputeProgram, PassProgram, build_program};
use super::reads::{Check, Removed, StampEnv, off};
use super::renumber::Renumbering;
use super::target::{
    ComputeBuffer, ComputeItem, ComputeZoneTarget, LoopStage, LoopTarget, RenderTextureTarget,
    ShaderTarget, SimulationStage, SimulationTarget,
};
use super::uniform_names::{UniformId, UniformTable};
use super::wire;
use crate::assets::VideoPlayback;
use crate::compatibility::NodePath;
use crate::frame::{
    Dep, FrameCompiler, FrameCompilerOptions, FrameProgram, FrameRef, FrameReuse, FrameSource,
    InputFrom, step_inputs,
};
use crate::graph::GraphNode;
use crate::nodes::CUSTOM_COMPUTE;
use crate::passes::SimulationState;
use crate::passes::TrackerDecl;
use crate::passes::{
    BufferSource, CANVAS_SIZE, DispatchDomain, FrameArg, KeptBuffer, LoopRead, LoopSource,
    SimulationRef, SizeBase, StateItem, StateRead, TextureFormat, TextureResolution, TextureSize,
    TextureSource, TextureSources, attachment_groups, loop_read_id, loop_source, same_size,
    state_read_id, state_source,
};
use crate::types::BufferElement;
use crate::zones::{DEFAULT_ITERATIONS, ITERATIONS_HANDLE, SKIP_HANDLE};

/// What the last pass of a plan writes: the frame drawn.
pub const PLAN_TARGET: &str = "target";

/// A texture a plan reads or writes.
#[derive(Clone, Debug, PartialEq)]
pub enum ResourceDecl {
    /// Written by a pass, then read.
    Transient {
        id: String,
        size: TextureSize,
        format: TextureFormat,
        /// Whether it has a full chain of mip levels, made after its pass.
        mips: bool,
    },
    /// A project asset's image, which the runtime is given; a video's frame at
    /// the project's time or, with `time`, at that project time instead.
    Media {
        id: String,
        asset: String,
        video: Option<VideoPlayback>,
        time: Option<FrameArg>,
    },
    /// A block-rate array's texture, `length` texels wide, written each frame from `node`'s `handle`.
    Array {
        id: String,
        node: String,
        handle: String,
        length: u32,
    },
    /// A simulation's state item, as of the previous frame or this one.
    State {
        id: String,
        texture: String,
        read: StateRead,
        format: TextureFormat,
        size: TextureSize,
        /// The simulation it's state of, by `SimulationRef::id`.
        simulation: String,
    },
    /// A Repeat Passes item, one of the two textures keeping it, as read in `read`'s moment.
    Loop {
        id: String,
        texture: String,
        read: LoopRead,
        format: TextureFormat,
        size: TextureSize,
        /// The loop it's an item of, by `SimulationRef::id`.
        loop_id: String,
    },
    Empty {
        id: String,
    },
    /// The points of a tracked person's set: a buffer of `vec4f` the host writes each frame.
    Tracked {
        id: String,
        /// The tracker's id (`TrackerDecl::id`).
        tracker: String,
        person: u32,
        set: frame_ir::tracking::Set,
        length: FrameArg,
    },
    /// A GPU buffer of `length` elements.
    Buffer {
        id: String,
        element: BufferElement,
        length: FrameArg,
    },
    /// A simulation's buffer item, as of the previous frame or this one.
    StateBuffer {
        id: String,
        /// The pair of buffers keeping it.
        buffer: String,
        read: StateRead,
        element: BufferElement,
        length: FrameArg,
        /// The simulation it's state of, by `SimulationRef::id`.
        simulation: String,
    },
    /// A Repeat Passes buffer item, one of the two buffers keeping it, as read in `read`'s moment.
    LoopBuffer {
        id: String,
        buffer: String,
        read: LoopRead,
        element: BufferElement,
        /// The loop it's an item of, by `SimulationRef::id`.
        loop_id: String,
    },
}

impl ResourceDecl {
    /// The size of its texture, if a size is declared.
    fn size(&self) -> Option<&TextureSize> {
        match self {
            Self::Transient { size, .. } | Self::State { size, .. } | Self::Loop { size, .. } => {
                Some(size)
            }
            _ => None,
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Transient { id, .. }
            | Self::Media { id, .. }
            | Self::Array { id, .. }
            | Self::State { id, .. }
            | Self::Loop { id, .. }
            | Self::Empty { id }
            | Self::Tracked { id, .. }
            | Self::Buffer { id, .. }
            | Self::StateBuffer { id, .. }
            | Self::LoopBuffer { id, .. } => id,
        }
    }
}

/// The simulation a pass computes something of, by `SimulationRef::id`; a
/// start pass draws its initial state, only on the frames it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PassSimulation {
    pub id: String,
    pub stage: Option<SimulationStage>,
}

/// A program drawing into textures (`writes`, or the frame for `PLAN_TARGET`).
#[derive(Clone, Debug, PartialEq)]
pub struct PassDecl {
    pub id: String,
    pub program: PassProgram,
    /// The lines of the program's code each node's statements are on, by node id.
    pub line_map: BTreeMap<String, Range<usize>>,
    /// The resources the program reads, by id.
    pub reads: Vec<String>,
    /// The resources it draws into, a colour attachment each, in the program's order.
    pub writes: Vec<String>,
    /// The node whose socket, render texture, simulation or loop the writes are of.
    pub source_node: Option<NodePath>,
    /// The Custom WGSL nodes and developer nodes its program holds, in emission order.
    pub custom_nodes: Vec<NodePath>,
    pub dev_nodes: Vec<NodePath>,
    /// The unrolled repeat zones the program holds as loops, and why.
    pub unroll_refused: Vec<UnrollRefusal>,
    /// The Custom WGSL nodes the program leaves out, and why.
    pub custom_refused: Vec<CustomRefusal>,
    pub simulation: Option<PassSimulation>,
    /// Its wire JSON once written, shared with the later plans reusing the pass.
    pub wire: WireText,
}

/// Text written once and shared, and the steps of the frame program it names. Derived, so it never makes two passes differ.
#[derive(Clone, Debug, Default)]
pub struct WireText(
    pub Rc<OnceCell<WrittenPass>>,
    pub Rc<OnceCell<Box<[usize]>>>,
);

/// A pass's wire JSON as written, and the serial that names it to a front end holding it.
#[derive(Debug)]
pub struct WrittenPass {
    pub serial: u64,
    pub text: String,
}

impl PartialEq for WireText {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// An item of a loop, kept in the textures of its `loop` resources.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopItem {
    pub id: String,
    /// The texture pair keeping it (see `loop_texture_id`).
    pub texture: String,
    pub format: TextureFormat,
    pub size: TextureSize,
}

/// A buffer item of a loop, kept in the buffers of its `loop-buffer` resources.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopBufferItem {
    pub id: String,
    /// The buffer pair keeping it.
    pub buffer: String,
    pub element: BufferElement,
    pub length: FrameArg,
}

/// A buffer item's copy into its pair, in place of the pass a texture item has: as far as
/// both reach, the rest 0.
#[derive(Clone, Debug, PartialEq)]
pub struct CopyDecl {
    pub id: String,
    /// The buffer copied; `None` for all 0.
    pub source: Option<String>,
    pub target: String,
    /// Set for a simulation's step that may keep its state: where `skip` isn't 0, the
    /// buffer named here (the previous frame's) is copied instead.
    pub keep: Option<(String, FrameArg)>,
    pub simulation: Option<PassSimulation>,
}

/// Passes repeated by a Repeat Passes zone: `start` draws the items' initial
/// values, each iteration draws `body` then `next`, which writes the items'
/// next values. Loops nest in a `body`.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopDecl {
    pub id: String,
    pub iterations: FrameArg,
    pub max: u32,
    pub items: Vec<LoopItem>,
    pub buffers: Vec<LoopBufferItem>,
    pub start: Vec<PlanNode>,
    pub body: Vec<PlanNode>,
    pub next: Vec<PlanNode>,
}

/// What a plan runs in order: a pass, a loop of passes, or a buffer's copy.
#[derive(Clone, Debug, PartialEq)]
pub enum PlanNode {
    Pass(Box<PassDecl>),
    Loop(LoopDecl),
    Copy(Box<CopyDecl>),
}

/// The passes of `nodes` in the order they run: a loop's start, then its body, then its next.
pub fn plan_passes(nodes: &[PlanNode]) -> Vec<&PassDecl> {
    let mut out = Vec::new();
    for node in nodes {
        match node {
            PlanNode::Pass(pass) => out.push(&**pass),
            PlanNode::Loop(l) => {
                out.extend(plan_passes(&l.start));
                out.extend(plan_passes(&l.body));
                out.extend(plan_passes(&l.next));
            }
            PlanNode::Copy(_) => {}
        }
    }
    out
}

/// The loops of `nodes`, each before those nested in it.
pub fn plan_loops(nodes: &[PlanNode]) -> Vec<&LoopDecl> {
    let mut out = Vec::new();
    for node in nodes {
        if let PlanNode::Loop(l) = node {
            out.push(l);
            out.extend(plan_loops(&l.start));
            out.extend(plan_loops(&l.body));
            out.extend(plan_loops(&l.next));
        }
    }
    out
}

/// How a frame is drawn. A pass is in the body of the innermost loop whose
/// items or iteration it reads, directly or through other passes, and before
/// all loops otherwise.
#[derive(Clone, Debug)]
pub struct RenderPlan {
    pub resources: Vec<ResourceDecl>,
    pub passes: Vec<PlanNode>,
    /// The uniform values of every pass: each program's block holds those it reads.
    pub uniforms: Vec<(UniformId, UniformValue)>,
    /// The unlinked inputs its uniforms hold, by uniform name, in the order they are met.
    pub uniform_inputs: Vec<(UniformId, UniformInput)>,
    /// The frame values the passes' programs read, computed on the CPU for each pass.
    pub frame: FrameProgram,
    /// The trackers the project has, whether the plan reads them or not: the player's plan keeps
    /// those whose values something reads.
    pub trackers: Vec<TrackerDecl>,
    /// The Body Points nodes whose buffer the plan holds: they need the compute tier, which
    /// no pass of the plan names a node for.
    pub tracked_nodes: Vec<crate::compatibility::NodePath>,
}

impl RenderPlan {
    /// The passes in the order they run; the last draws the frame.
    pub fn flat_passes(&self) -> Vec<&PassDecl> {
        plan_passes(&self.passes)
    }

    /// The uniforms' values by name, as answers and recorded results write them.
    pub fn uniforms_text(&self) -> Vec<(String, UniformValue)> {
        self.uniforms
            .iter()
            .map(|(id, value)| (self.frame.names.name(*id).to_string(), value.clone()))
            .collect()
    }

    /// The uniform inputs by uniform name.
    pub fn uniform_inputs_text(&self) -> Vec<(String, UniformInput)> {
        self.uniform_inputs
            .iter()
            .map(|(id, input)| (self.frame.names.name(*id).to_string(), input.clone()))
            .collect()
    }

    /// The pass drawing the frame.
    pub fn target(&self) -> Option<&PassDecl> {
        self.flat_passes().last().copied()
    }

    /// Whether the plan keeps state between frames, which drawing it then needs.
    pub fn simulates(&self) -> bool {
        self.resources.iter().any(|r| {
            matches!(
                r,
                ResourceDecl::State { .. } | ResourceDecl::StateBuffer { .. }
            )
        })
    }

    pub fn resource(&self, id: &str) -> Option<&ResourceDecl> {
        self.resources.iter().find(|r| r.id() == id)
    }
}

fn buffer_resource(source: &BufferSource) -> ResourceDecl {
    match source {
        BufferSource::Compute {
            id,
            element,
            length,
            ..
        } => ResourceDecl::Buffer {
            id: id.clone(),
            element: *element,
            length: length.clone(),
        },
        BufferSource::State {
            id,
            buffer,
            read,
            element,
            length,
            simulation,
        } => ResourceDecl::StateBuffer {
            id: id.clone(),
            buffer: buffer.clone(),
            read: *read,
            element: *element,
            length: length.clone(),
            simulation: simulation.id(),
        },
        BufferSource::Loop {
            id,
            buffer,
            read,
            element,
            loop_ref,
            ..
        } => ResourceDecl::LoopBuffer {
            id: id.clone(),
            buffer: buffer.clone(),
            read: *read,
            element: *element,
            loop_id: loop_ref.id(),
        },
        BufferSource::Tracked {
            id,
            tracker,
            person,
            set,
            length,
        } => ResourceDecl::Tracked {
            id: id.clone(),
            tracker: tracker.clone(),
            person: *person,
            set: *set,
            length: length.clone(),
        },
    }
}

fn resource_of(source: &TextureSource) -> ResourceDecl {
    match source {
        TextureSource::Compute {
            id, size, format, ..
        } => ResourceDecl::Transient {
            id: id.clone(),
            size: size.clone(),
            format: *format,
            mips: false,
        },
        TextureSource::Render {
            id,
            size,
            format,
            mips,
            ..
        } => ResourceDecl::Transient {
            id: id.clone(),
            size: size.clone(),
            format: *format,
            mips: *mips,
        },
        TextureSource::Media {
            id,
            asset,
            video,
            time,
        } => ResourceDecl::Media {
            id: id.clone(),
            asset: asset.clone(),
            video: *video,
            time: time.clone(),
        },
        TextureSource::Array {
            id,
            node,
            handle,
            length,
        } => ResourceDecl::Array {
            id: id.clone(),
            node: node.clone(),
            handle: handle.clone(),
            length: *length,
        },
        TextureSource::State {
            id,
            texture,
            read,
            format,
            size,
            simulation,
        } => ResourceDecl::State {
            id: id.clone(),
            texture: texture.clone(),
            read: *read,
            format: *format,
            size: size.clone(),
            simulation: simulation.id(),
        },
        TextureSource::Loop(LoopSource {
            id,
            texture,
            read,
            format,
            size,
            loop_ref,
        }) => ResourceDecl::Loop {
            id: id.clone(),
            texture: texture.clone(),
            read: *read,
            format: *format,
            size: size.clone(),
            loop_id: loop_ref.id(),
        },
        TextureSource::Empty => ResourceDecl::Empty { id: source.id() },
    }
}

/// A node of the plan under construction: loops refer to their nodes by index.
enum Built {
    Pass(Box<PassDecl>),
    Loop(Box<LoopBuild>),
    Copy(Box<CopyDecl>),
}

struct LoopBuild {
    decl: LoopDecl,
    start: Vec<usize>,
    body: Vec<usize>,
    next: Vec<usize>,
    /// The loops it's inside of, once built.
    inside: BTreeSet<String>,
    /// Loops found later are inside the ones found before them they depend on.
    rank: usize,
    /// The resources its items are read as.
    outputs: Vec<String>,
}

/// A pass whose inputs are still being built, with what's reached through them
/// and reads what it writes: a compute zone reading a state, say, whose step
/// reads the zone's texture. Those nodes go after it.
struct Building {
    /// What it and the nodes waiting for it write.
    writes: Vec<String>,
    waiting: Vec<(usize, Inside)>,
}

#[derive(Clone, Copy)]
enum Place {
    Loop(usize, LoopStage),
}

type Inside = BTreeSet<String>;

/// A pass's shader as a plan generated it, kept for later plans.
pub struct CachedPass {
    wire: WireText,
    target: Option<ShaderTarget>,
    target_size: TextureSize,
    sized_by: Option<Rc<TextureSource>>,
    source: Rc<GeneratedPass>,
}

/// A compute pass as generated: its program, what of the graph it was made
/// from (for later plans to tell whether it still holds), and its lines by node.
pub struct GeneratedCompute {
    pub program: ComputeProgram,
    pub reads: PassReads,
    pub line_map: BTreeMap<String, Range<usize>>,
    /// The uniform values and unlinked inputs the program's uniform block holds.
    pub uniforms: Vec<(UniformId, UniformValue)>,
    pub uniform_inputs: Vec<(UniformId, UniformInput)>,
    pub custom_refused: Vec<CustomRefusal>,
}

/// A pass as generated, before a plan adds it.
pub enum GeneratedPass {
    Render(Box<ShaderSource>),
    Compute(Box<GeneratedCompute>),
}

impl GeneratedPass {
    /// The textures it reads, in binding order.
    fn read_sources(&self) -> Vec<TextureSource> {
        match self {
            Self::Render(source) => source.textures.iter().map(|t| t.source.clone()).collect(),
            Self::Compute(generated) => generated
                .program
                .textures
                .iter()
                .map(|t| t.source.clone())
                .collect(),
        }
    }

    /// The buffers it reads, in binding order.
    fn read_buffers(&self) -> Vec<BufferSource> {
        match self {
            Self::Render(source) => source.buffers.iter().map(|b| b.source.clone()).collect(),
            Self::Compute(generated) => generated
                .program
                .buffers
                .iter()
                .filter(|b| b.access == BufferAccess::Read)
                .map(|b| b.source.clone())
                .collect(),
        }
    }

    fn frame_refs(&self) -> Vec<FrameRef> {
        match self {
            Self::Render(source) => source
                .frame_values
                .iter()
                .map(|v| v.reference.clone())
                .collect(),
            Self::Compute(generated) => generated
                .program
                .frame_value_refs
                .values()
                .cloned()
                .collect(),
        }
    }
}

fn generate_pass<'g>(
    graph: CodegenGraph<'g>,
    options: &ShaderOptions,
    sources: &TextureSources<'g>,
    target: Option<&ShaderTarget>,
    size: &TextureSize,
    frame: &FrameCompiler<'g>,
    memo: &mut PlanMemo<'g>,
) -> Result<GeneratedPass, CodegenError> {
    match target {
        Some(ShaderTarget::ComputeZone(zone)) => {
            let source = generate_shader_with(graph, options, sources, target, size, frame, memo)?;
            let (program, line_map) = zone.program(&source, frame.names())?;
            Ok(GeneratedPass::Compute(Box::new(GeneratedCompute {
                program,
                reads: source.reads,
                line_map,
                uniforms: source.uniforms,
                uniform_inputs: source.uniform_inputs,
                custom_refused: source.custom_refused,
            })))
        }
        _ => generate_shader_with(graph, options, sources, target, size, frame, memo)
            .map(|source| GeneratedPass::Render(Box::new(source))),
    }
}

/// What a later plan can reuse of a plan: its frame values and its passes'
/// shaders, by pass key.
pub struct PlanReuse {
    pub frame: FrameReuse,
    passes: FxHashMap<String, Rc<CachedPass>>,
    /// How many of the plan's passes were generated, the others being an earlier plan's.
    pub made: usize,
}

struct PlanBuilder<'a, 'g> {
    graph: CodegenGraph<'g>,
    /// The earlier plan's passes, to reuse where nothing they read changed.
    previous: Option<&'g FxHashMap<String, Rc<CachedPass>>>,
    passes: FxHashMap<String, Rc<CachedPass>>,
    options: &'a ShaderOptions,
    sources: &'a TextureSources<'g>,
    frame: &'a FrameCompiler<'g>,
    deps: DepsCache,
    memo: PlanMemo<'g>,
    nodes: Vec<Built>,
    top: Vec<usize>,
    resources: FxIndexMap<String, ResourceDecl>,
    /// The resources `declare_sized` made, which nothing but a frame step may read.
    declared: FxHashSet<String>,
    uniforms: UniformTable<UniformValue>,
    uniform_inputs: UniformTable<UniformInput>,
    /// The loops each pass key's pass is inside of; a key is visited once.
    visited: FxHashMap<String, Inside>,
    /// The loops each texture made by a pass is inside of, by resource id.
    inside_of_resource: FxHashMap<String, Inside>,
    /// The loops built so far, by loop id.
    loops: FxHashMap<String, usize>,
    /// The passes being built, outermost first.
    building: Vec<Building>,
    error: Option<CodegenError>,
    /// The passes generated rather than kept.
    made: usize,
}

impl<'g> PlanBuilder<'_, 'g> {
    /// The earlier plan's shader for a pass, if nothing it was generated from changed.
    fn reused_pass(
        &self,
        key: &str,
        target: Option<&ShaderTarget>,
        target_size: &TextureSize,
        sized_by: Option<&TextureSource>,
    ) -> Option<Rc<CachedPass>> {
        let cached = self.previous.and_then(|p| p.get(key))?;
        self.frame.reuse()?;
        let project = self.graph.project;
        let (reads, uniform_inputs) = match &*cached.source {
            GeneratedPass::Render(source) => (&source.reads, &source.uniform_inputs),
            GeneratedPass::Compute(generated) => (&generated.reads, &generated.uniform_inputs),
        };
        // Cheapest first, and the root before the frame compiler: asking it computes frame values,
        // which a graph that has changed may not want computed.
        let removed = Removed::new(uniform_inputs.iter().map(|(_, u)| (&*u.node, &*u.input)));
        let env = StampEnv {
            project,
            defs: &self.memo.defs,
            sources: self.sources,
            frame: self.frame,
            removed: &removed,
            names: &self.memo.names,
        };
        let root_ok = reads
            .root
            .as_ref()
            .is_some_and(|root| root.holds(&env, self.sources));
        if !root_ok {
            return None;
        }
        // What the pass holds of sizes may be numbered otherwise now (`Renumbering`): the
        // comparisons below keep both sides of each, which are the same but for those numbers
        // or are not the same.
        let mut renumbering = Renumbering::default();
        let mut now_reads: Vec<(&TextureRead, Option<Rc<TextureResolution>>)> = Vec::new();
        if !off(Check::Textures) {
            for read in reads
                .textures
                .iter()
                .chain(reads.fingerprints.iter().flat_map(|f| f.iter()))
            {
                // A source with no step of the frame program in it is what it was when
                // nothing an edit reached its node can have changed it; one with steps
                // is asked again, which registers what they read.
                if self.texture_unchanged(read) {
                    now_reads.push((read, None));
                    continue;
                }
                let now = if read.input {
                    self.sources.input_rc(&read.path, &read.node, &read.handle)
                } else {
                    self.sources.output_rc(&read.path, &read.node, &read.handle)
                };
                now_reads.push((read, Some(now)));
            }
        }
        for (read, now) in &now_reads {
            match now {
                None => renumbering.source(read.source.source_ref(), read.source.source_ref()),
                Some(now) => renumbering.source(read.source.source_ref(), now.source_ref()),
            }
        }
        let buffers_ok = off(Check::Buffers)
            || reads.buffers.iter().all(|read| {
                let now = self
                    .sources
                    .buffer_input(&read.path, &read.node, &read.input);
                now == read.source
            });
        if !buffers_ok {
            return None;
        }
        let now_states: Vec<Option<Rc<crate::passes::SimulationState>>> = if off(Check::States) {
            Vec::new()
        } else {
            reads
                .states
                .iter()
                .map(|read| {
                    if read.looping {
                        self.sources.loop_state(&read.path, &read.zone)
                    } else {
                        self.sources.simulation(&read.path, &read.zone)
                    }
                })
                .collect()
        };
        for (read, now) in reads.states.iter().zip(&now_states) {
            match (&read.state, now.as_deref()) {
                (Some(kept), Some(now)) => renumbering.state(kept, now),
                (None, None) => {}
                _ => return None,
            }
        }
        match (cached.target.as_ref(), target) {
            (Some(kept), Some(now)) => {
                if !renumbering.target(kept, now) {
                    return None;
                }
            }
            (None, None) => {}
            _ => return None,
        }
        renumbering.size(&cached.target_size, target_size);
        match (cached.sized_by.as_deref(), sized_by) {
            (Some(kept), Some(now)) => renumbering.source(kept, now),
            (None, None) => {}
            _ => return None,
        }
        let map = if renumbering.differs() {
            Some(renumbering.map()?)
        } else {
            None
        };
        let unchanged = reads
            .frame
            .iter()
            .all(|read| read.holds(self.sources, self.frame, &self.memo.asked));
        let refs = cached.source.frame_refs();
        let refs: Vec<&FrameRef> = refs.iter().collect();
        if !(unchanged && self.frame.reuse_refs(&refs)) {
            return None;
        }
        let Some(map) = map else {
            return Some(cached.clone());
        };
        let GeneratedPass::Render(source) = &*cached.source else {
            return None;
        };
        let source = map.patch(source)?;
        Some(Rc::new(CachedPass {
            wire: WireText::default(),
            target: target.cloned(),
            target_size: target_size.clone(),
            sized_by: sized_by.map(|source| Rc::new(source.clone())),
            source: Rc::new(GeneratedPass::Render(Box::new(source))),
        }))
    }

    /// Whether the texture socket `read` was of resolves as it did: nothing an edit since the
    /// earlier plan reached its node, which the resolution is a function of. What the steps it
    /// names read is registered as asking again would (`FrameCompiler::reuse_refs`), if this
    /// program still has them.
    fn texture_unchanged(&self, read: &TextureRead) -> bool {
        let found = self
            .memo
            .asked
            .instance(self.sources, self.frame, &read.path);
        let Some(instance) = &found.instance else {
            return false;
        };
        let unchanged = instance
            .doc
            .node_index(&read.node)
            .is_some_and(|at| found.identical || self.frame.node_unchanged(instance, at));
        unchanged && self.frame.reuse_refs(&wire::resolution_refs(&read.source))
    }

    fn set_resource(&mut self, resource: ResourceDecl) {
        self.resources.insert(resource.id().to_owned(), resource);
    }

    /// Declares the textures frame values read the sizes of that no pass reads,
    /// and what each declared texture is sized relative to. A group no one reads
    /// has such values too: what writes these textures isn't built.
    fn declare_sized(&mut self, sized: Vec<TextureSource>) {
        for source in sized {
            self.declare_size_of(&source);
        }
        let mut next = 0;
        while let Some((_, resource)) = self.resources.get_index(next) {
            next += 1;
            if let Some(TextureSize::Scale {
                of: SizeBase::Resource(base),
                ..
            }) = resource.size()
                && !self.resources.contains_key(base)
                && let Some(source) = self.sources.by_id(base)
            {
                self.declare_size_of(&source);
            }
        }
    }

    fn declare_size_of(&mut self, source: &TextureSource) {
        if self.resources.contains_key(&source.id()) {
            return;
        }
        let resource = match source {
            // A loop's items are declared with the loop, and this one isn't run.
            TextureSource::Loop(item) if !self.loops.contains_key(&item.loop_ref.id()) => {
                ResourceDecl::Transient {
                    id: source.id(),
                    size: item.size.clone(),
                    format: item.format,
                    mips: false,
                }
            }
            _ => resource_of(source),
        };
        self.declared.insert(source.id());
        self.resources.insert(source.id(), resource);
    }

    /// What the plan's passes and trackers read of the frame program: the uniforms, by place in the program's
    /// uniform maps, and the textures and buffers whose sizes its steps read, and the textures
    /// `declare_sized` made that those name (the caller drops the others). A step nothing runs reads stays in the program, its
    /// numbers being part of the passes' text, but the plan holds nothing for it.
    fn live_names(&mut self, passes: &[PlanNode], trackers: &[TrackerDecl]) -> LiveUniforms {
        let mut roots = Vec::new();
        wire::steps_named_by_nodes(passes, &mut roots);
        for tracker in trackers {
            wire::steps_named_by_tracker(tracker, &mut roots);
        }
        for (id, resource) in &self.resources {
            if !self.declared.contains(id) {
                wire::steps_named_by_resource(resource, &mut roots);
            }
        }
        let mut names: FxHashSet<String> = FxHashSet::default();
        let mut live: Vec<bool> = Vec::new();
        let mut values: Vec<bool> = Vec::new();
        let mut inputs: Vec<bool> = Vec::new();
        let mut kept: FxHashSet<String> = FxHashSet::default();
        loop {
            let grew =
                self.frame
                    .with_steps_and_uniforms(|steps, uniforms, uniform_inputs| {
                        live.resize(steps.len(), false);
                        values.resize(uniforms.len(), false);
                        inputs.resize(uniform_inputs.len(), false);
                        let mut grew = false;
                        while let Some(at) = roots.pop() {
                            if live.get(at).is_none_or(|&known| known) {
                                continue;
                            }
                            live[at] = true;
                            let step = &steps[at];
                            for dep in step.reads() {
                                match *dep {
                                    Dep::Step(from) => roots.push(from as usize),
                                    Dep::Uniform(name) => {
                                        let place = uniforms.get_index_of(&name);
                                        if let Some(place) = place
                                            && std::mem::replace(&mut values[place], true)
                                        {
                                            continue;
                                        }
                                        // Mostly at the same place in both maps, which are filled together.
                                        let place = place
                                            .filter(|&at| {
                                                uniform_inputs
                                                    .get_index(at)
                                                    .is_some_and(|(found, _)| *found == name)
                                            })
                                            .or_else(|| uniform_inputs.get_index_of(&name));
                                        if let Some(place) = place {
                                            inputs[place] = true;
                                        }
                                    }
                                }
                            }
                            if step.reads_named() {
                                for input in step_inputs(step) {
                                    if let InputFrom::Source {
                                        source:
                                            FrameSource::TextureSize(name)
                                            | FrameSource::BufferLength(name),
                                    } = &input.from
                                        && !names.contains(name)
                                    {
                                        names.insert(name.clone());
                                        grew = true;
                                    }
                                }
                            }
                        }
                        grew
                    });
            // A texture a live step reads the size of is declared with what it is sized from.
            let mut declare: Vec<String> = names
                .iter()
                .filter(|id| self.declared.contains(*id) && !kept.contains(*id))
                .cloned()
                .collect();
            while let Some(id) = declare.pop() {
                if !kept.insert(id.clone()) {
                    continue;
                }
                if let Some(resource) = self.resources.get(&id) {
                    wire::steps_named_by_resource(resource, &mut roots);
                    if let Some(TextureSize::Scale {
                        of: SizeBase::Resource(base),
                        ..
                    }) = resource.size()
                        && self.declared.contains(base)
                    {
                        declare.push(base.clone());
                    }
                }
            }
            if !grew && roots.is_empty() {
                break;
            }
        }
        let tracked = self.frame.with_steps(|steps| {
            steps.iter().zip(&live).any(|(step, &live)| {
                live && step_inputs(step).any(|input| {
                    matches!(
                        &input.from,
                        InputFrom::Source { source: FrameSource::Live(name) }
                            if name.starts_with("track.")
                    )
                })
            })
        });
        LiveUniforms {
            values,
            inputs,
            kept,
            tracked,
        }
    }

    fn fail(&mut self, error: CodegenError) {
        self.error.get_or_insert(error);
    }

    /// The run of a simulation's items, in its passes, holding `texture`'s.
    fn run_of(&self, reference: &SimulationRef, texture: &str) -> Option<Vec<StateItem>> {
        let state = self.sources.simulation(&reference.path, &reference.zone)?;
        attachment_groups(&state.items)
            .into_iter()
            .find(|run| run.iter().any(|i| i.texture == texture))
    }

    /// The loops of the innermost-ranked loop in `inside`, if any.
    fn container_of(&self, inside: &Inside) -> Option<usize> {
        let mut innermost: Option<(usize, usize)> = None;
        for id in inside {
            let Some(&index) = self.loops.get(id) else {
                continue;
            };
            let Built::Loop(l) = &self.nodes[index] else {
                continue;
            };
            if innermost.is_none_or(|(rank, _)| l.rank > rank) {
                innermost = Some((l.rank, index));
            }
        }
        innermost.map(|(_, index)| index)
    }

    fn place_in(&mut self, inside: &Inside, node: usize) {
        match self.container_of(inside) {
            Some(loop_index) => {
                if let Built::Loop(l) = &mut self.nodes[loop_index] {
                    l.body.push(node);
                }
            }
            None => self.top.push(node),
        }
    }

    /// Places a finished node, unless it reads what a pass still being built
    /// writes: then it waits for the outermost such pass, so for all of them.
    fn settle(&mut self, node: usize, inside: Inside) {
        if let Some(at) = self
            .building
            .iter()
            .position(|b| self.reads_any(node, &b.writes))
        {
            let mut writes = Vec::new();
            self.writes_of(node, &mut writes);
            self.building[at].writes.append(&mut writes);
            self.building[at].waiting.push((node, inside));
        } else {
            self.place_in(&inside, node);
        }
    }

    fn reads_any(&self, node: usize, ids: &[String]) -> bool {
        match &self.nodes[node] {
            Built::Pass(pass) => pass.reads.iter().any(|r| ids.contains(r)),
            Built::Copy(copy) => copy
                .source
                .iter()
                .chain(copy.keep.as_ref().map(|(previous, _)| previous))
                .any(|r| ids.contains(r)),
            Built::Loop(l) => [&l.start, &l.body, &l.next]
                .into_iter()
                .flatten()
                .any(|&node| self.reads_any(node, ids)),
        }
    }

    fn writes_of(&self, node: usize, into: &mut Vec<String>) {
        match &self.nodes[node] {
            Built::Pass(pass) => into.extend(pass.writes.iter().cloned()),
            Built::Copy(copy) => into.push(copy.target.clone()),
            Built::Loop(l) => into.extend(l.outputs.iter().cloned()),
        }
    }

    fn push_node(&mut self, built: Built) -> usize {
        self.nodes.push(built);
        self.nodes.len() - 1
    }

    /// Walks the work from `root` with an explicit stack of frames. A chain of
    /// textures makes a chain of calls as long as itself, which would overflow
    /// a small thread stack if each call were a Rust call.
    fn run(&mut self, root: Frame) -> Inside {
        let mut stack = vec![root];
        let mut returned = None;
        while let Some(mut frame) = stack.pop() {
            match self.step(&mut frame, returned.take()) {
                Next::Call(child) => {
                    stack.push(frame);
                    stack.push(child);
                }
                Next::Done(inside) => returned = Some(inside),
            }
        }
        returned.unwrap_or_default()
    }

    fn step(&mut self, frame: &mut Frame, returned: Option<Inside>) -> Next {
        match frame {
            Frame::Include(f) => self.step_include(f),
            Frame::Visit(f) => self.step_visit(f, returned),
            Frame::Loop(f) => self.step_loop(f, returned),
            Frame::Inside(f) => self.step_inside(f, returned),
            Frame::Refs(f) => self.step_refs(f, returned),
            Frame::Size(f) => self.step_size(f, returned),
            Frame::Copy(f) => self.step_copy(f, returned),
            Frame::Buffer(f) => self.step_buffer(f, returned),
        }
    }

    fn step_include(&mut self, f: &mut IncludeFrame) -> Next {
        match std::mem::replace(&mut f.phase, IncludePhase::Finished) {
            IncludePhase::Start => {
                let source = f.source.clone();
                self.set_resource(resource_of(&source));
                match &*source {
                    TextureSource::Render {
                        id,
                        target,
                        size,
                        draw,
                        ..
                    } => match draw {
                        Some(draw) => {
                            let ids: Vec<String> = draw.run.iter().map(|i| i.id.clone()).collect();
                            f.phase = IncludePhase::Drawn;
                            Next::Call(visit_frame(VisitArgs {
                                key: format!("textures:{}", ids.join(",")),
                                writes: ids,
                                target: Some(ShaderTarget::RenderTexture(RenderTextureTarget {
                                    path: draw.path.clone(),
                                    node: draw.node.clone(),
                                    items: draw.run.clone(),
                                })),
                                simulation: None,
                                place: None,
                                target_size: Some(size.clone()),
                                sized_by: draw.like.clone(),
                            }))
                        }
                        None => Next::Call(visit_frame(VisitArgs {
                            key: id.clone(),
                            writes: vec![id.clone()],
                            target: Some(ShaderTarget::Socket(target.clone())),
                            simulation: None,
                            place: None,
                            target_size: Some(size.clone()),
                            sized_by: None,
                        })),
                    },
                    TextureSource::State {
                        simulation,
                        texture,
                        read,
                        ..
                    } => {
                        let Some(items) = self.run_of(simulation, texture) else {
                            return Next::Done(Inside::new());
                        };
                        // What's read as the previous frame's state is the last frame's step, so
                        // it has to be stepped every frame, read as its current state or not.
                        if *read == StateRead::Previous {
                            let start =
                                self.simulation_visit(simulation, SimulationStage::Start, &items);
                            f.phase = IncludePhase::Started {
                                simulation: simulation.clone(),
                                items,
                            };
                            Next::Call(visit_frame(start))
                        } else {
                            let step =
                                self.simulation_visit(simulation, SimulationStage::Step, &items);
                            Next::Call(visit_frame(step))
                        }
                    }
                    TextureSource::Loop(item) => match self.begin_loop(&item.loop_ref) {
                        Some(frame) => Next::Call(Frame::Loop(Box::new(frame))),
                        None => Next::Done(Inside::new()),
                    },
                    TextureSource::Compute { zone, .. } => match self.compute_visit(zone) {
                        Some(visit) => Next::Call(visit),
                        None => Next::Done(Inside::new()),
                    },
                    TextureSource::Media { .. }
                    | TextureSource::Array { .. }
                    | TextureSource::Empty => Next::Done(Inside::new()),
                }
            }
            IncludePhase::Drawn => {
                if let TextureSource::Render {
                    size,
                    mips,
                    draw: Some(draw),
                    ..
                } = &*f.source
                {
                    for item in &draw.run {
                        self.set_resource(ResourceDecl::Transient {
                            id: item.id.clone(),
                            size: size.clone(),
                            format: item.format,
                            mips: *mips,
                        });
                    }
                }
                Next::Done(Inside::new())
            }
            IncludePhase::Started { simulation, items } => {
                let step = self.simulation_visit(&simulation, SimulationStage::Step, &items);
                Next::Call(visit_frame(step))
            }
            IncludePhase::Finished => Next::Done(Inside::new()),
        }
    }

    /// The visit of a compute zone's dispatch, declaring what it writes.
    fn compute_visit(&mut self, zone: &SimulationRef) -> Option<Frame> {
        let state = self.sources.compute_state(&zone.path, &zone.zone)?;
        for item in &state.items {
            self.set_resource(resource_of(&TextureSource::Compute {
                id: item.texture.clone(),
                zone: zone.clone(),
                item: item.item.id.clone(),
                format: item.format,
                size: item.size.clone(),
            }));
        }
        let target = compute_zone_target(self.sources, &state)?;
        let mut writes: Vec<String> = state.items.iter().map(|i| i.texture.clone()).collect();
        let (mut target_size, mut sized_by) = (None, None);
        if let ShaderTarget::ComputeZone(z) = &target {
            match &z.domain {
                DispatchDomain::Item(index) => {
                    if let Some(item) = state.items.get(*index) {
                        target_size = Some(item.size.clone());
                        sized_by = item.like.clone();
                    }
                }
                DispatchDomain::Size(size) => target_size = Some(size.clone()),
            }
            for buffer in &z.buffers {
                self.set_resource(buffer_resource(&buffer.source));
                writes.push(buffer.source.id().to_owned());
            }
        }
        Some(visit_frame(VisitArgs {
            key: format!("compute:{}", zone.id()),
            writes,
            target: Some(target),
            simulation: None,
            place: None,
            target_size,
            sized_by,
        }))
    }

    /// The arguments of a simulation's pass at `stage`, declaring what it writes.
    fn simulation_visit(
        &mut self,
        reference: &SimulationRef,
        stage: SimulationStage,
        items: &[StateItem],
    ) -> VisitArgs {
        let read = if stage == SimulationStage::Start {
            StateRead::Previous
        } else {
            StateRead::Current
        };
        let writes: Vec<String> = items
            .iter()
            .map(|i| state_read_id(&i.texture, read))
            .collect();
        for (item, write) in items.iter().zip(&writes) {
            debug_assert_eq!(*write, state_source(reference, item, read).id());
            self.set_resource(resource_of(&state_source(reference, item, read)));
        }
        let key = format!("{}:{}", stage.id(), writes.join(","));
        let first = items.first();
        VisitArgs {
            key,
            writes,
            target: Some(ShaderTarget::Simulation(SimulationTarget {
                simulation: reference.clone(),
                stage,
                items: items.to_vec(),
            })),
            simulation: Some(PassSimulation {
                id: reference.id(),
                stage: Some(stage),
            }),
            place: None,
            target_size: first.map(|i| i.size.clone()),
            sized_by: first.and_then(|i| i.like.clone()),
        }
    }

    /// Declares a Repeat Passes zone's loop, and the arguments of its start and
    /// next passes, which the returned frame visits. `None` if it's built already
    /// or can't be built yet.
    fn begin_loop(&mut self, reference: &SimulationRef) -> Option<LoopFrame> {
        let id = reference.id();
        if self.loops.contains_key(&id) {
            return None;
        }
        let state = self.sources.loop_state(&reference.path, &reference.zone)?;
        let instance = self.sources.instance(&reference.path)?;
        let input = instance.doc.node(&reference.zone)?;
        let iterations = self
            .frame
            .input_arg(&reference.path, &reference.zone, ITERATIONS_HANDLE, 0)
            .unwrap_or_else(|| FrameArg::Literal(stored_iterations(input)));
        let mut decl = LoopDecl {
            id: id.clone(),
            iterations: iterations.clone(),
            max: crate::zones::zone_max_iterations(input),
            items: state
                .items
                .iter()
                .map(|i| LoopItem {
                    id: i.item.id.clone(),
                    texture: i.texture.clone(),
                    format: i.format,
                    size: i.size.clone(),
                })
                .collect(),
            buffers: Vec::new(),
            start: Vec::new(),
            body: Vec::new(),
            next: Vec::new(),
        };
        decl.buffers = state
            .kept_buffers
            .iter()
            .map(|b| LoopBufferItem {
                id: b.item.id.clone(),
                buffer: b.buffer.clone(),
                element: b.element,
                length: b.length.clone(),
            })
            .collect();
        let rank = self.loops.len();
        let index = self.push_node(Built::Loop(Box::new(LoopBuild {
            decl,
            start: Vec::new(),
            body: Vec::new(),
            next: Vec::new(),
            inside: Inside::new(),
            rank,
            outputs: Vec::new(),
        })));
        self.loops.insert(id.clone(), index);
        let mut outputs = Vec::new();
        for item in &state.items {
            for read in [LoopRead::Current, LoopRead::Next, LoopRead::Final] {
                let resource =
                    resource_of(&TextureSource::Loop(loop_source(reference, item, read)));
                outputs.push(resource.id().to_owned());
                self.set_resource(resource);
            }
        }
        let mut jobs = VecDeque::new();
        for run in attachment_groups(&state.items) {
            for stage in [LoopStage::Start, LoopStage::Next] {
                let writes: Vec<String> = run
                    .iter()
                    .map(|i| loop_read_id(&i.texture, stage.written()))
                    .collect();
                let stage_name = match stage {
                    LoopStage::Start => "start",
                    LoopStage::Next => "next",
                };
                let key = format!("{stage_name}:{}", writes.join(","));
                let first = run.first();
                jobs.push_back(visit_frame(VisitArgs {
                    key,
                    writes,
                    target: Some(ShaderTarget::Loop(LoopTarget {
                        loop_ref: reference.clone(),
                        stage,
                        items: run.clone(),
                    })),
                    simulation: None,
                    place: Some(Place::Loop(index, stage)),
                    target_size: first.map(|i| i.size.clone()),
                    sized_by: first.and_then(|i| i.like.clone()),
                }));
            }
        }
        for item in &state.kept_buffers {
            for read in [LoopRead::Current, LoopRead::Next, LoopRead::Final] {
                let resource = buffer_resource(&BufferSource::kept_loop(reference, item, read));
                outputs.push(resource.id().to_owned());
                self.set_resource(resource);
            }
            for kind in [CopyKind::LoopStart, CopyKind::LoopNext] {
                jobs.push_back(copy_frame(CopyArgs {
                    reference: reference.clone(),
                    item: item.clone(),
                    kind,
                    place: Some(index),
                }));
            }
        }
        if let Built::Loop(l) = &mut self.nodes[index] {
            l.outputs = outputs;
        }
        Some(LoopFrame {
            id,
            index,
            jobs,
            iterations,
            sizes: state
                .items
                .iter()
                .map(|i| i.size.clone())
                .chain(state.kept_buffers.iter().map(|b| TextureSize::Pixels {
                    width: b.length.clone(),
                    height: FrameArg::Literal(1.0),
                }))
                .collect(),
            inside: Inside::new(),
            phase: LoopPhase::Passes,
        })
    }

    fn step_loop(&mut self, f: &mut LoopFrame, returned: Option<Inside>) -> Next {
        if let Some(inside) = returned {
            f.inside.extend(inside);
        }
        loop {
            match f.phase {
                LoopPhase::Passes => {
                    if let Some(job) = f.jobs.pop_front() {
                        return Next::Call(job);
                    }
                    f.phase = LoopPhase::Iterations;
                }
                LoopPhase::Iterations => {
                    f.phase = LoopPhase::Sizes;
                    if let Some(call) = arg_call(&f.iterations) {
                        return Next::Call(call);
                    }
                }
                LoopPhase::Sizes => {
                    if let Some(size) = f.sizes.pop_front() {
                        return Next::Call(Frame::Size(SizeFrame {
                            size,
                            stage: SizeStage::First,
                            inside: Inside::new(),
                        }));
                    }
                    f.phase = LoopPhase::Finish;
                }
                LoopPhase::Finish => {
                    let mut inside = std::mem::take(&mut f.inside);
                    inside.remove(&f.id);
                    if let Built::Loop(l) = &mut self.nodes[f.index] {
                        l.inside = inside.clone();
                    }
                    self.settle(f.index, inside.clone());
                    return Next::Done(inside);
                }
            }
        }
    }

    fn step_visit(&mut self, f: &mut VisitFrame, returned: Option<Inside>) -> Next {
        if let Some(inside) = returned {
            f.inside.extend(inside);
        }
        loop {
            match f.phase {
                VisitPhase::Start => {
                    if let Some(done) = self.visited.get(&f.args.key) {
                        return Next::Done(done.clone());
                    }
                    // Reached again through what it reads: nothing of a cycle is inside anything.
                    self.visited.insert(f.args.key.clone(), Inside::new());
                    self.building.push(Building {
                        writes: f.args.writes.clone(),
                        waiting: Vec::new(),
                    });
                    let target = f.args.target.as_ref();
                    let sized_by = f.args.sized_by.as_deref();
                    let pass = match self.reused_pass(&f.args.key, target, &f.size, sized_by) {
                        Some(pass) => pass,
                        None => match generate_pass(
                            self.graph,
                            self.options,
                            self.sources,
                            target,
                            &f.size,
                            self.frame,
                            &mut self.memo,
                        ) {
                            Ok(generated) => {
                                self.made += 1;
                                Rc::new(CachedPass {
                                    wire: WireText::default(),
                                    target: f.args.target.clone(),
                                    target_size: f.size.clone(),
                                    sized_by: f.args.sized_by.clone(),
                                    source: Rc::new(generated),
                                })
                            }
                            Err(error) => {
                                self.fail(error);
                                return Next::Done(Inside::new());
                            }
                        },
                    };
                    // A pass that reads what it writes would read what its own work is changing.
                    let buffers = pass.source.read_buffers();
                    let textures = pass.source.read_sources();
                    if let Some(read) = textures
                        .iter()
                        .map(TextureSource::id)
                        .chain(buffers.iter().map(|b| b.id().to_owned()))
                        .find(|id| f.args.writes.contains(id))
                    {
                        self.fail(CodegenError::Unsupported(format!(
                            "a pass can't sample {read} while it writes it"
                        )));
                        return Next::Done(Inside::new());
                    }
                    self.passes.insert(f.args.key.clone(), pass.clone());
                    f.inputs = pass
                        .source
                        .read_sources()
                        .into_iter()
                        .map(Rc::new)
                        .chain(f.args.sized_by.clone())
                        .collect();
                    f.buffers = buffers;
                    f.pass = Some(pass);
                    f.phase = VisitPhase::Include;
                }
                VisitPhase::Include => {
                    if let Some(source) = f.inputs.get(f.next).cloned() {
                        f.next += 1;
                        return Next::Call(Frame::Include(IncludeFrame {
                            source,
                            phase: IncludePhase::Start,
                        }));
                    }
                    if let Some(buffer) = f.buffers.get(f.next - f.inputs.len()).cloned() {
                        f.next += 1;
                        if let Some(call) = self.include_buffer(&buffer) {
                            return Next::Call(call);
                        }
                        continue;
                    }
                    f.next = 0;
                    f.phase = VisitPhase::Inside;
                }
                VisitPhase::Inside => {
                    if let Some(source) = f.inputs.get(f.next).cloned() {
                        f.next += 1;
                        return Next::Call(Frame::Inside(InsideFrame {
                            source,
                            started: false,
                            inside: Inside::new(),
                        }));
                    }
                    if let Some(buffer) = f.buffers.get(f.next - f.inputs.len()) {
                        f.next += 1;
                        f.inside.extend(self.buffer_inside(buffer));
                        if let Some(length) = arg_call(buffer.length()) {
                            return Next::Call(length);
                        }
                        continue;
                    }
                    f.phase = VisitPhase::Refs;
                }
                VisitPhase::Refs => {
                    f.phase = VisitPhase::Size;
                    if let Some(pass) = &f.pass {
                        let refs = pass.source.frame_refs();
                        if !refs.is_empty() {
                            return Next::Call(Frame::Refs(RefsFrame {
                                refs: refs.into(),
                                textures: VecDeque::new(),
                                pending: None,
                                buffer: None,
                                inside: Inside::new(),
                            }));
                        }
                    }
                }
                VisitPhase::Size => {
                    f.phase = VisitPhase::Finish;
                    return Next::Call(Frame::Size(SizeFrame {
                        size: f.size.clone(),
                        stage: SizeStage::First,
                        inside: Inside::new(),
                    }));
                }
                VisitPhase::Finish => return Next::Done(self.finish_pass(f)),
            }
        }
    }

    /// Adds a pass, once everything it reads is in the plan, and returns the loops it's inside of.
    fn finish_pass(&mut self, f: &mut VisitFrame) -> Inside {
        let Some(pass) = f.pass.take() else {
            return Inside::new();
        };
        let inside = std::mem::take(&mut f.inside);
        let key = f.args.key.clone();
        self.visited.insert(key.clone(), inside.clone());
        for id in &f.args.writes {
            self.inside_of_resource.insert(id.clone(), inside.clone());
        }
        let read_count = pass.source.read_sources().len();
        let (
            program,
            line_map,
            custom_nodes,
            dev_nodes,
            unroll_refused,
            custom_refused,
            generated_simulation,
        ) = match &*pass.source {
            GeneratedPass::Render(generated) => {
                for (name, value) in &generated.uniforms {
                    self.uniforms.insert(*name, value.clone());
                }
                for (name, input) in &generated.uniform_inputs {
                    self.uniform_inputs.insert(*name, input.clone());
                }
                let program = build_program(
                    &generated.fragment,
                    &generated.uniforms,
                    &super::program::ProgramParts {
                        names: self.frame.names(),
                        textures: &generated.textures,
                        samplers: &generated.samplers,
                        buffers: &generated.buffers,
                        targets: generated.targets.as_deref(),
                        frame_values: &generated.frame_values,
                        glsl: self.options.glsl,
                        copies_texture: generated.copies_texture,
                    },
                );
                (
                    PassProgram::Render(program),
                    generated.line_map.clone(),
                    generated.custom_nodes.clone(),
                    generated.dev_nodes.clone(),
                    generated.unroll_refused.clone(),
                    generated.custom_refused.clone(),
                    generated.simulation.clone(),
                )
            }
            GeneratedPass::Compute(generated) => {
                for (name, value) in &generated.uniforms {
                    self.uniforms.insert(*name, value.clone());
                }
                for (name, input) in &generated.uniform_inputs {
                    self.uniform_inputs.insert(*name, input.clone());
                }
                (
                    PassProgram::Compute(generated.program.clone()),
                    generated.line_map.clone(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    generated.custom_refused.clone(),
                    None,
                )
            }
        };
        let simulation = f
            .args
            .simulation
            .clone()
            .or_else(|| generated_simulation.map(|id| PassSimulation { id, stage: None }));
        let node = self.push_node(Built::Pass(Box::new(PassDecl {
            id: format!("pass:{key}"),
            program,
            line_map,
            reads: {
                let mut reads: Vec<String> = Vec::new();
                for id in f.inputs[..read_count]
                    .iter()
                    .map(|s| s.id())
                    .chain(f.buffers.iter().map(|b| b.id().to_owned()))
                {
                    if !reads.contains(&id) {
                        reads.push(id);
                    }
                }
                reads
            },
            writes: f.args.writes.clone(),
            source_node: f.args.target.as_ref().and_then(target_node),
            custom_nodes,
            dev_nodes,
            unroll_refused,
            custom_refused,
            simulation,
            wire: pass.wire.clone(),
        })));
        let waiting = self.building.pop().map(|b| b.waiting).unwrap_or_default();
        match f.args.place {
            Some(Place::Loop(index, stage)) => {
                if let Built::Loop(l) = &mut self.nodes[index] {
                    match stage {
                        LoopStage::Start => l.start.push(node),
                        LoopStage::Next => l.next.push(node),
                    }
                }
            }
            None => self.settle(node, inside.clone()),
        }
        for (node, inside) in waiting {
            self.settle(node, inside);
        }
        inside
    }

    /// Declares a buffer a pass or copy reads, and gives the call building what writes it.
    fn include_buffer(&mut self, buffer: &BufferSource) -> Option<Frame> {
        self.set_resource(buffer_resource(buffer));
        match buffer {
            BufferSource::Compute { zone, .. } => self.compute_visit(zone),
            BufferSource::State {
                buffer,
                read,
                simulation,
                ..
            } => {
                let state = self
                    .sources
                    .simulation(&simulation.path, &simulation.zone)?;
                let item = state.kept_buffers.iter().find(|b| b.buffer == *buffer)?;
                let job = |kind| CopyArgs {
                    reference: simulation.clone(),
                    item: item.clone(),
                    kind,
                    place: None,
                };
                // What's read as the previous frame's is the last frame's step, so it has to
                // be stepped every frame, as a texture's is.
                let jobs = match read {
                    StateRead::Previous => VecDeque::from([
                        job(CopyKind::SimulationStart),
                        job(CopyKind::SimulationStep),
                    ]),
                    StateRead::Current => VecDeque::from([job(CopyKind::SimulationStep)]),
                };
                Some(Frame::Buffer(Box::new(BufferFrame { jobs })))
            }
            BufferSource::Loop { loop_ref, .. } => self
                .begin_loop(loop_ref)
                .map(|frame| Frame::Loop(Box::new(frame))),
            // The host writes it: nothing in the plan builds it.
            BufferSource::Tracked { .. } => None,
        }
    }

    /// The loops a pass reading `buffer` is inside of because of it.
    fn buffer_inside(&self, buffer: &BufferSource) -> Inside {
        match buffer {
            BufferSource::Compute { .. } => self
                .inside_of_resource
                .get(buffer.id())
                .cloned()
                .unwrap_or_default(),
            BufferSource::State { .. } | BufferSource::Tracked { .. } => Inside::new(),
            BufferSource::Loop { read, loop_ref, .. } => {
                let id = loop_ref.id();
                if *read != LoopRead::Final {
                    return Inside::from([id]);
                }
                match self.loops.get(&id).map(|&i| &self.nodes[i]) {
                    Some(Built::Loop(l)) => l.inside.clone(),
                    _ => Inside::new(),
                }
            }
        }
    }

    fn step_buffer(&mut self, f: &mut BufferFrame, _returned: Option<Inside>) -> Next {
        match f.jobs.pop_front() {
            Some(job) => Next::Call(copy_frame(job)),
            None => Next::Done(Inside::new()),
        }
    }

    /// Adds a buffer item's copy, once what it copies is in the plan.
    fn step_copy(&mut self, f: &mut CopyFrame, returned: Option<Inside>) -> Next {
        if let Some(inside) = returned {
            f.inside.extend(inside);
        }
        let args = &f.args;
        let target = args.kind.target(&args.reference, &args.item);
        loop {
            match f.phase {
                CopyPhase::Start => {
                    let key = format!("copy:{}", target.id());
                    if let Some(done) = self.visited.get(&key) {
                        return Next::Done(done.clone());
                    }
                    self.visited.insert(key, Inside::new());
                    self.set_resource(buffer_resource(&target));
                    f.phase = CopyPhase::Keep;
                    if args.kind == CopyKind::SimulationStep {
                        f.skip = self.skip_of(&args.reference);
                        if f.skip.is_some() {
                            let previous = BufferSource::state(
                                &args.reference,
                                &args.item,
                                StateRead::Previous,
                            );
                            self.set_resource(buffer_resource(&previous));
                            return Next::Call(copy_frame(CopyArgs {
                                reference: args.reference.clone(),
                                item: args.item.clone(),
                                kind: CopyKind::SimulationStart,
                                place: None,
                            }));
                        }
                    }
                }
                CopyPhase::Keep => {
                    f.phase = CopyPhase::Source;
                    if let Some(skip) = f.skip.as_ref().and_then(arg_call) {
                        return Next::Call(skip);
                    }
                }
                CopyPhase::Source => {
                    f.phase = CopyPhase::Inside;
                    f.source = self.copy_source(&args.reference, &args.item, args.kind);
                    if let Some(source) = &f.source
                        && let Some(call) = self.include_buffer(source)
                    {
                        return Next::Call(call);
                    }
                }
                CopyPhase::Inside => {
                    f.phase = CopyPhase::Length;
                    if let Some(source) = &f.source {
                        f.inside.extend(self.buffer_inside(source));
                        if let Some(length) = arg_call(source.length()) {
                            return Next::Call(length);
                        }
                    }
                }
                CopyPhase::Length => {
                    f.phase = CopyPhase::Finish;
                    if let Some(length) = arg_call(&args.item.length) {
                        return Next::Call(length);
                    }
                }
                CopyPhase::Finish => return Next::Done(self.finish_copy(f, &target)),
            }
        }
    }

    fn finish_copy(&mut self, f: &mut CopyFrame, target: &BufferSource) -> Inside {
        let args = &f.args;
        let inside = std::mem::take(&mut f.inside);
        let id = target.id().to_owned();
        self.visited.insert(format!("copy:{id}"), inside.clone());
        self.inside_of_resource.insert(id.clone(), inside.clone());
        let keep = f.skip.take().map(|skip| {
            let previous = BufferSource::state(&args.reference, &args.item, StateRead::Previous);
            (previous.id().to_owned(), skip)
        });
        let stage = match args.kind {
            CopyKind::SimulationStart => Some(SimulationStage::Start),
            CopyKind::SimulationStep => Some(SimulationStage::Step),
            CopyKind::LoopStart | CopyKind::LoopNext => None,
        };
        let node = self.push_node(Built::Copy(Box::new(CopyDecl {
            id: format!("copy:{id}"),
            source: f.source.as_ref().map(|s| s.id().to_owned()),
            target: id,
            keep,
            simulation: stage.map(|stage| PassSimulation {
                id: args.reference.id(),
                stage: Some(stage),
            }),
        })));
        match args.place {
            Some(index) => {
                if let Built::Loop(l) = &mut self.nodes[index] {
                    match args.kind {
                        CopyKind::LoopStart => l.start.push(node),
                        _ => l.next.push(node),
                    }
                }
            }
            None => self.settle(node, inside.clone()),
        }
        inside
    }

    /// The buffer linked to the node a copy takes its values from.
    fn copy_source(
        &self,
        reference: &SimulationRef,
        item: &KeptBuffer,
        kind: CopyKind,
    ) -> Option<BufferSource> {
        let node = match kind {
            CopyKind::SimulationStart | CopyKind::LoopStart => reference.zone.clone(),
            CopyKind::SimulationStep | CopyKind::LoopNext => {
                let instance = self.sources.instance(&reference.path)?;
                instance.zones.zones.get(&reference.zone)?.output_id.clone()
            }
        };
        self.sources
            .buffer_input(&reference.path, &node, &item.item.id)
    }

    /// A simulation's Skip, unless it's never set.
    fn skip_of(&self, reference: &SimulationRef) -> Option<FrameArg> {
        let instance = self.sources.instance(&reference.path)?;
        let output = instance
            .doc
            .node(&instance.zones.zones.get(&reference.zone)?.output_id)?;
        let stored = output
            .data
            .values
            .get(SKIP_HANDLE)
            .is_some_and(|v| v.component(0) != 0.0);
        let skip = self
            .frame
            .input_arg(&reference.path, &output.id, SKIP_HANDLE, 0)
            .unwrap_or(FrameArg::Literal(f64::from(u8::from(stored))));
        (skip != FrameArg::Literal(0.0)).then_some(skip)
    }

    fn step_inside(&mut self, f: &mut InsideFrame, returned: Option<Inside>) -> Next {
        if let Some(inside) = returned {
            f.inside.extend(inside);
        }
        if f.started {
            return Next::Done(std::mem::take(&mut f.inside));
        }
        f.started = true;
        let source = f.source.clone();
        let call = match &*source {
            TextureSource::Loop(item) => {
                let id = item.loop_ref.id();
                if item.read == LoopRead::Final {
                    if let Some(&index) = self.loops.get(&id)
                        && let Built::Loop(l) = &self.nodes[index]
                    {
                        f.inside.extend(l.inside.iter().cloned());
                    }
                } else {
                    f.inside.insert(id);
                }
                None
            }
            TextureSource::Media { time, .. } => time.as_ref().and_then(arg_call),
            TextureSource::Array { .. } => None,
            TextureSource::Render { id, size, .. } => {
                if let Some(loops) = self.inside_of_resource.get(id) {
                    f.inside.extend(loops.iter().cloned());
                }
                Some(size_call(size))
            }
            TextureSource::State { size, .. } => Some(size_call(size)),
            TextureSource::Compute { id, size, .. } => {
                if let Some(loops) = self.inside_of_resource.get(id) {
                    f.inside.extend(loops.iter().cloned());
                }
                Some(size_call(size))
            }
            TextureSource::Empty => None,
        };
        match call {
            Some(call) => Next::Call(call),
            None => Next::Done(std::mem::take(&mut f.inside)),
        }
    }

    fn step_refs(&mut self, f: &mut RefsFrame, returned: Option<Inside>) -> Next {
        if let Some(inside) = returned {
            f.inside.extend(inside);
        }
        loop {
            if let Some(buffer) = f.buffer.take() {
                f.inside.extend(self.buffer_inside(&buffer));
            }
            if let Some(source) = f.pending.take() {
                return Next::Call(Frame::Inside(InsideFrame {
                    source,
                    started: false,
                    inside: Inside::new(),
                }));
            }
            if let Some(id) = f.textures.pop_front() {
                if let Some(buffer) = self.sources.buffer_by_id(&id) {
                    if let FrameArg::Frame(length) = buffer.length() {
                        f.refs.push_back(length.clone());
                    }
                    let call = self.include_buffer(&buffer);
                    // A dispatch's loops are its resources', known once it's built.
                    f.buffer = Some(Box::new(buffer));
                    match call {
                        Some(call) => return Next::Call(call),
                        None => continue,
                    }
                }
                if let Some(source) = self.sources.by_id(&id) {
                    let source = Rc::new(source);
                    f.pending = Some(source.clone());
                    return Next::Call(Frame::Include(IncludeFrame {
                        source,
                        phase: IncludePhase::Start,
                    }));
                }
                continue;
            }
            let Some(reference) = f.refs.pop_front() else {
                return Next::Done(std::mem::take(&mut f.inside));
            };
            let needs = self.deps.deps(self.frame, &reference);
            f.inside.extend(needs.loops.iter().cloned());
            f.textures = needs.textures.iter().cloned().collect();
        }
    }

    fn step_size(&mut self, f: &mut SizeFrame, returned: Option<Inside>) -> Next {
        if let Some(inside) = returned {
            f.inside.extend(inside);
        }
        loop {
            match f.stage {
                SizeStage::First => {
                    f.stage = SizeStage::Second;
                    let arg = match &f.size {
                        TextureSize::Pixels { width, .. } => width,
                        TextureSize::Scale { scale, .. } => scale,
                    };
                    if let Some(call) = arg_call(arg) {
                        return Next::Call(call);
                    }
                }
                SizeStage::Second => {
                    f.stage = SizeStage::Done;
                    match &f.size {
                        TextureSize::Pixels { height, .. } => {
                            if let Some(call) = arg_call(height) {
                                return Next::Call(call);
                            }
                        }
                        TextureSize::Scale {
                            of: SizeBase::Resource(resource),
                            ..
                        } => {
                            if let Some(loops) = self.inside_of_resource.get(resource) {
                                f.inside.extend(loops.iter().cloned());
                            }
                        }
                        TextureSize::Scale { .. } => {}
                    }
                }
                SizeStage::Done => return Next::Done(std::mem::take(&mut f.inside)),
            }
        }
    }
}

/// Work the plan builder has started and not finished. Each resumes when the
/// frame it called returns its loops, so calls nest only in this stack.
enum Frame {
    Include(IncludeFrame),
    Visit(Box<VisitFrame>),
    Loop(Box<LoopFrame>),
    Inside(InsideFrame),
    Refs(RefsFrame),
    Size(SizeFrame),
    Copy(Box<CopyFrame>),
    Buffer(Box<BufferFrame>),
}

/// Whether a frame finished with its loops, or calls another frame first.
enum Next {
    Call(Frame),
    Done(Inside),
}

/// Which of a buffer item's copies: what a texture item's passes are.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyKind {
    SimulationStart,
    SimulationStep,
    LoopStart,
    LoopNext,
}

impl CopyKind {
    /// The buffer of the item's pair it writes.
    fn target(self, reference: &SimulationRef, item: &KeptBuffer) -> BufferSource {
        match self {
            Self::SimulationStart => BufferSource::state(reference, item, StateRead::Previous),
            Self::SimulationStep => BufferSource::state(reference, item, StateRead::Current),
            Self::LoopStart => BufferSource::kept_loop(reference, item, LoopRead::Current),
            Self::LoopNext => BufferSource::kept_loop(reference, item, LoopRead::Next),
        }
    }
}

struct CopyArgs {
    reference: SimulationRef,
    item: KeptBuffer,
    kind: CopyKind,
    /// The loop it's in the start or next of.
    place: Option<usize>,
}

struct CopyFrame {
    args: CopyArgs,
    skip: Option<FrameArg>,
    source: Option<BufferSource>,
    inside: Inside,
    phase: CopyPhase,
}

#[derive(Clone, Copy)]
enum CopyPhase {
    Start,
    Keep,
    Source,
    Inside,
    Length,
    Finish,
}

/// The copies making a simulation's buffer what a read of it gives.
struct BufferFrame {
    jobs: VecDeque<CopyArgs>,
}

fn copy_frame(args: CopyArgs) -> Frame {
    Frame::Copy(Box::new(CopyFrame {
        args,
        skip: None,
        source: None,
        inside: Inside::new(),
        phase: CopyPhase::Start,
    }))
}

/// What `visit` builds a pass from.
struct VisitArgs {
    key: String,
    writes: Vec<String>,
    target: Option<ShaderTarget>,
    simulation: Option<PassSimulation>,
    place: Option<Place>,
    target_size: Option<TextureSize>,
    /// A texture the pass doesn't read, but its size follows.
    sized_by: Option<Rc<TextureSource>>,
}

/// The node a target draws for.
fn target_node(target: &ShaderTarget) -> Option<NodePath> {
    Some(match target {
        ShaderTarget::Socket(s) => NodePath {
            path: s.path.clone(),
            node: s.node.clone(),
        },
        ShaderTarget::RenderTexture(r) => NodePath {
            path: r.path.clone(),
            node: r.node.clone(),
        },
        ShaderTarget::Simulation(s) => NodePath {
            path: s.simulation.path.clone(),
            node: s.simulation.zone.clone(),
        },
        ShaderTarget::Loop(l) => NodePath {
            path: l.loop_ref.path.clone(),
            node: l.loop_ref.zone.clone(),
        },
        ShaderTarget::ComputeZone(zone) => NodePath {
            path: zone.zone.path.clone(),
            node: zone.zone.zone.clone(),
        },
    })
}

/// The dispatch of a compute zone or a Custom Compute node: its items, and the workgroup,
/// texel and domain its settings give.
fn compute_zone_target(
    sources: &TextureSources<'_>,
    state: &SimulationState,
) -> Option<ShaderTarget> {
    let dispatch = sources.compute_dispatch(state)?;
    let domain_size = match &dispatch.domain {
        DispatchDomain::Item(index) => state.items.get(*index).map(|i| i.size.clone()),
        DispatchDomain::Size(_) => None,
    };
    Some(ShaderTarget::ComputeZone(Box::new(ComputeZoneTarget {
        zone: state.reference.clone(),
        kernel: sources
            .instance(&state.reference.path)?
            .doc
            .node(&state.reference.zone)?
            .is(CUSTOM_COMPUTE),
        items: state
            .items
            .iter()
            .map(|i| ComputeItem {
                scattered: sources.is_scattered(state, &i.item.id),
                item: i.item.id.clone(),
                texture: i.texture.clone(),
                format: i.format,
                clipped: domain_size
                    .as_ref()
                    .is_none_or(|size| !same_size(size, &i.size)),
            })
            .collect(),
        buffers: state
            .buffers
            .iter()
            .map(|b| ComputeBuffer {
                item: b.item.id.clone(),
                label: b.item.label.clone(),
                source: BufferSource::Compute {
                    id: BufferSource::compute_id(&state.reference, &b.item.id),
                    zone: state.reference.clone(),
                    element: b.element,
                    length: b.length.clone(),
                },
                mode: b.mode,
            })
            .collect(),
        workgroup_size: dispatch.workgroup,
        texels_per_workgroup: dispatch.texels,
        domain: dispatch.domain,
    })))
}

fn visit_frame(args: VisitArgs) -> Frame {
    let size = args.target_size.clone().unwrap_or(CANVAS_SIZE);
    Frame::Visit(Box::new(VisitFrame {
        args,
        size,
        pass: None,
        inputs: Vec::new(),
        buffers: Vec::new(),
        next: 0,
        inside: Inside::new(),
        phase: VisitPhase::Start,
    }))
}

/// The call adding the loops a size or time argument depends on, if it's a frame value.
fn arg_call(arg: &FrameArg) -> Option<Frame> {
    match arg {
        FrameArg::Frame(reference) => Some(Frame::Refs(RefsFrame {
            refs: VecDeque::from([reference.clone()]),
            textures: VecDeque::new(),
            pending: None,
            buffer: None,
            inside: Inside::new(),
        })),
        FrameArg::Literal(_) => None,
    }
}

fn size_call(size: &TextureSize) -> Frame {
    Frame::Size(SizeFrame {
        size: size.clone(),
        stage: SizeStage::First,
        inside: Inside::new(),
    })
}

enum IncludePhase {
    Start,
    /// The Render Texture's pass is drawn; its items are declared after.
    Drawn,
    /// The simulation's start pass is drawn; its step pass follows.
    Started {
        simulation: SimulationRef,
        items: Vec<StateItem>,
    },
    Finished,
}

/// Declares a texture a pass reads, and adds the passes making it before the one reading it.
struct IncludeFrame {
    source: Rc<TextureSource>,
    phase: IncludePhase,
}

enum VisitPhase {
    Start,
    Include,
    Inside,
    Refs,
    Size,
    Finish,
}

struct VisitFrame {
    args: VisitArgs,
    size: TextureSize,
    pass: Option<Rc<CachedPass>>,
    /// The textures the pass reads, then the texture its size follows.
    inputs: Vec<Rc<TextureSource>>,
    /// The buffers the pass reads, gone through after `inputs`.
    buffers: Vec<BufferSource>,
    next: usize,
    inside: Inside,
    phase: VisitPhase,
}

enum LoopPhase {
    Passes,
    Iterations,
    Sizes,
    Finish,
}

struct LoopFrame {
    id: String,
    index: usize,
    jobs: VecDeque<Frame>,
    iterations: FrameArg,
    sizes: VecDeque<TextureSize>,
    inside: Inside,
    phase: LoopPhase,
}

/// The loops a texture read depends on: its own loops, and those of its size or time.
struct InsideFrame {
    source: Rc<TextureSource>,
    started: bool,
    inside: Inside,
}

/// The loops frame values depend on, and of the textures they read.
struct RefsFrame {
    refs: VecDeque<FrameRef>,
    textures: VecDeque<String>,
    /// The texture of the current reference, whose loops are added once it's included.
    pending: Option<Rc<TextureSource>>,
    /// The buffer of the current reference, likewise.
    buffer: Option<Box<BufferSource>>,
    inside: Inside,
}

enum SizeStage {
    First,
    Second,
    Done,
}

/// The loops a texture size depends on.
struct SizeFrame {
    size: TextureSize,
    stage: SizeStage,
    inside: Inside,
}

/// The iterations a Repeat Passes zone stores, when its count isn't a frame value.
fn stored_iterations(input: &GraphNode) -> f64 {
    input
        .data
        .values
        .get(ITERATIONS_HANDLE)
        .map_or(f64::from(DEFAULT_ITERATIONS), |v| v.component(0))
}

/// The passes drawing the graph: the fragment output's, after those of the
/// values it reads rendered to textures, of the simulations and loops whose
/// state it reads, and of what those read, each once however many read it.
pub fn generate_render_plan(
    graph: CodegenGraph<'_>,
    options: &ShaderOptions,
) -> Result<RenderPlan, CodegenError> {
    generate_render_plan_reusing(graph, options, None).map(|(plan, _)| plan)
}

/// What a plan's steps read: the uniforms, by place in the frame program's values and inputs, the
/// textures `declare_sized` made, and whether one reads a tracked value.
struct LiveUniforms {
    values: Vec<bool>,
    inputs: Vec<bool>,
    kept: FxHashSet<String>,
    tracked: bool,
}

/// `generate_render_plan`, reusing the frame values and the passes' shaders
/// of an earlier plan (with what it gave to reuse) where nothing they're made
/// from changed since, and giving what a later plan can reuse of this one.
pub fn generate_render_plan_reusing<'g>(
    graph: CodegenGraph<'g>,
    options: &ShaderOptions,
    previous: Option<(&'g PlanReuse, &'g RenderPlan)>,
) -> Result<(RenderPlan, PlanReuse), CodegenError> {
    let sources = TextureSources::new(graph);
    let frame = FrameCompiler::reusing(
        graph,
        sources.clone(),
        FrameCompilerOptions {
            // Only the interface is uniform then, and the frame program reads none of it.
            uniform_scopes: if options.interface_only {
                Vec::new()
            } else {
                options.uniform_scopes.clone()
            },
            texture_size: true,
        },
        previous.map(|(reuse, plan)| (&reuse.frame, &plan.frame)),
    );
    let mut builder = PlanBuilder {
        graph,
        previous: previous.map(|(reuse, _)| &reuse.passes),
        passes: FxHashMap::default(),
        options,
        sources: &sources,
        frame: &frame,
        deps: DepsCache::with(frame.reused_deps()),
        memo: PlanMemo::default(),
        nodes: Vec::new(),
        top: Vec::new(),
        resources: FxIndexMap::default(),
        declared: FxHashSet::default(),
        uniforms: UniformTable::with_numbers(frame.names().len()),
        uniform_inputs: UniformTable::with_numbers(frame.names().len()),
        visited: FxHashMap::default(),
        inside_of_resource: FxHashMap::default(),
        loops: FxHashMap::default(),
        building: Vec::new(),
        error: None,
        made: 0,
    };
    builder.run(visit_frame(VisitArgs {
        key: PLAN_TARGET.to_owned(),
        writes: vec![PLAN_TARGET.to_owned()],
        target: None,
        simulation: None,
        place: None,
        target_size: None,
        sized_by: None,
    }));
    if let Some(error) = builder.error.take() {
        return Err(error);
    }
    builder.declare_sized(frame.sized_textures());
    let passes = build_tree(&builder.nodes, &builder.top);
    let tracked: Vec<String> = builder
        .resources
        .values()
        .filter_map(|r| match r {
            ResourceDecl::Tracked { id, .. } => Some(id.clone()),
            _ => None,
        })
        .collect();
    let mut live = builder.live_names(&passes, &[]);
    // Only a plan that reads a tracked value or buffer has trackers. Their smoothing and their
    // video's time are frame values, so they are found while the frame compiler is still alive,
    // and what those read is live too.
    let reads_tracking = !tracked.is_empty() || live.tracked;
    let (trackers, tracked_nodes) = if reads_tracking {
        let ids: Vec<&str> = tracked.iter().map(String::as_str).collect();
        let nodes = builder
            .sources
            .tracked_readers(&ids)
            .into_iter()
            .map(|(path, node)| crate::compatibility::NodePath { path, node })
            .collect();
        (builder.sources.trackers(), nodes)
    } else {
        (Vec::new(), Vec::new())
    };
    if !trackers.is_empty() {
        live = builder.live_names(&passes, &trackers);
    }
    let declared = &builder.declared;
    builder
        .resources
        .retain(|id, _| !declared.contains(id) || live.kept.contains(id));
    frame.with_uniforms(|values, inputs| {
        for (place, (name, value)) in values.iter().enumerate() {
            if live.values[place] {
                builder.uniforms.insert(*name, value.clone());
            }
        }
        for (place, (name, input)) in inputs.iter().enumerate() {
            if live.inputs[place] {
                builder.uniform_inputs.insert(*name, input.clone());
            }
        }
    });
    let program = frame.take_program();
    let mut frame_reuse = frame.take_reuse(&program);
    frame_reuse.deps = builder.deps.take();
    let reuse = PlanReuse {
        frame: frame_reuse,
        passes: builder.passes,
        made: builder.made,
    };
    let resources: Vec<ResourceDecl> = builder.resources.into_values().collect();
    Ok((
        RenderPlan {
            resources,
            passes,
            uniforms: builder.uniforms.into_entries(),
            uniform_inputs: builder.uniform_inputs.into_entries(),
            frame: program,
            trackers,
            tracked_nodes,
        },
        reuse,
    ))
}

/// The plan tree of the arena's nodes listed in `indices`.
fn build_tree(nodes: &[Built], indices: &[usize]) -> Vec<PlanNode> {
    indices
        .iter()
        .map(|&index| match &nodes[index] {
            Built::Pass(pass) => PlanNode::Pass(pass.clone()),
            Built::Loop(l) => PlanNode::Loop(LoopDecl {
                start: build_tree(nodes, &l.start),
                body: build_tree(nodes, &l.body),
                next: build_tree(nodes, &l.next),
                ..l.decl.clone()
            }),
            Built::Copy(copy) => PlanNode::Copy(copy.clone()),
        })
        .collect()
}
