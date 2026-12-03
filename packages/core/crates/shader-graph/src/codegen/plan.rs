//! How a frame is drawn: passes in order, each reading the textures earlier
//! ones wrote (or, for a simulation's state, the previous frame's), the last
//! drawing the frame. Repeat Passes zones are loops of passes.

use rustc_hash::FxHashMap;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::rc::Rc;

use indexmap::IndexMap;

/// An `IndexMap` with the fast hasher: its keys are ours, not an attacker's.
type FxIndexMap<K, V> = IndexMap<K, V, rustc_hash::FxBuildHasher>;

use super::dependencies::DepsCache;
use super::generate::{
    CodegenError, CodegenGraph, PlanMemo, ShaderOptions, ShaderSource, generate_shader_with,
};
use super::literals::{UniformInput, UniformValue};
use super::program::{ShaderProgram, build_program};
use super::target::{
    LoopStage, LoopTarget, RenderTextureTarget, ShaderTarget, SimulationStage, SimulationTarget,
};
use crate::assets::VideoPlayback;
use crate::frame::{FrameCompiler, FrameCompilerOptions, FrameProgram, FrameReuse};
use crate::graph::GraphNode;
use crate::passes::{
    CANVAS_SIZE, FrameArg, LoopRead, LoopSource, SimulationRef, SizeBase, StateItem, StateRead,
    TextureFormat, TextureSize, TextureSource, TextureSources, attachment_groups, loop_read_id,
    loop_source, state_read_id, state_source,
};
use crate::zones::{DEFAULT_ITERATIONS, ITERATIONS_HANDLE};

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
}

impl ResourceDecl {
    pub fn id(&self) -> &str {
        match self {
            Self::Transient { id, .. }
            | Self::Media { id, .. }
            | Self::State { id, .. }
            | Self::Loop { id, .. }
            | Self::Empty { id } => id,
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
    pub program: ShaderProgram,
    /// The lines of the program's code each node's statements are on, by node id.
    pub line_map: BTreeMap<String, Range<usize>>,
    /// The resources the program reads, by id.
    pub reads: Vec<String>,
    /// The resources it draws into, a colour attachment each, in the program's order.
    pub writes: Vec<String>,
    pub simulation: Option<PassSimulation>,
    /// Its wire JSON once written, shared with the later plans reusing the pass.
    pub wire: WireText,
}

/// Text written once and shared. Derived, so it never makes two passes differ.
#[derive(Clone, Debug, Default)]
pub struct WireText(pub Rc<OnceCell<String>>);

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

/// Passes repeated by a Repeat Passes zone: `start` draws the items' initial
/// values, each iteration draws `body` then `next`, which writes the items'
/// next values. Loops nest in a `body`.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopDecl {
    pub id: String,
    pub iterations: FrameArg,
    pub max: u32,
    pub items: Vec<LoopItem>,
    pub start: Vec<PlanNode>,
    pub body: Vec<PlanNode>,
    pub next: Vec<PlanNode>,
}

/// What a plan runs in order: a pass, or a loop of passes.
#[derive(Clone, Debug, PartialEq)]
pub enum PlanNode {
    Pass(Box<PassDecl>),
    Loop(LoopDecl),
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
#[derive(Clone, Debug, PartialEq)]
pub struct RenderPlan {
    pub resources: Vec<ResourceDecl>,
    pub passes: Vec<PlanNode>,
    /// The uniform values of every pass: each program's block holds those it reads.
    pub uniforms: Vec<(String, UniformValue)>,
    /// The unlinked inputs its uniforms hold, by uniform name, in the order they are met.
    pub uniform_inputs: Vec<(String, UniformInput)>,
    /// The frame values the passes' programs read, computed on the CPU for each pass.
    pub frame: FrameProgram,
}

impl RenderPlan {
    /// The passes in the order they run; the last draws the frame.
    pub fn flat_passes(&self) -> Vec<&PassDecl> {
        plan_passes(&self.passes)
    }

    /// The pass drawing the frame.
    pub fn target(&self) -> Option<&PassDecl> {
        self.flat_passes().last().copied()
    }

    /// Whether the plan keeps state between frames, which drawing it then needs.
    pub fn simulates(&self) -> bool {
        self.resources
            .iter()
            .any(|r| matches!(r, ResourceDecl::State { .. }))
    }

    pub fn resource(&self, id: &str) -> Option<&ResourceDecl> {
        self.resources.iter().find(|r| r.id() == id)
    }
}

fn resource_of(source: &TextureSource) -> ResourceDecl {
    match source {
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
    sized_by: Option<TextureSource>,
    source: Rc<ShaderSource>,
}

/// What a later plan can reuse of a plan: its frame values and its passes'
/// shaders, by pass key.
pub struct PlanReuse {
    pub frame: FrameReuse,
    passes: FxHashMap<String, Rc<CachedPass>>,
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
    uniforms: FxIndexMap<String, UniformValue>,
    uniform_inputs: FxIndexMap<String, UniformInput>,
    /// The loops each pass key's pass is inside of; a key is visited once.
    visited: FxHashMap<String, Inside>,
    /// The loops each texture made by a pass is inside of, by resource id.
    inside_of_resource: FxHashMap<String, Inside>,
    /// The loops built so far, by loop id.
    loops: FxHashMap<String, usize>,
    error: Option<CodegenError>,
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
        let cached = self.previous?.get(key)?;
        let reusing = self.frame.reuse()?;
        if cached.target.as_ref() != target
            || cached.target_size != *target_size
            || cached.sized_by.as_ref() != sized_by
        {
            return None;
        }
        let project = self.graph.project;
        let reads = &cached.source.reads;
        let unchanged =
            reads.bodies.iter().all(|body| {
                reusing.nodes_unchanged(project, self.sources, &body.path, &body.nodes)
            }) && reads
                .textures
                .iter()
                .chain(reads.fingerprints.iter().flat_map(|f| f.iter()))
                .all(|read| {
                    let now = if read.input {
                        self.sources.input_rc(&read.path, &read.node, &read.handle)
                    } else {
                        self.sources.output_rc(&read.path, &read.node, &read.handle)
                    };
                    now.source_ref() == read.source.source_ref()
                })
                && reads.states.iter().all(|read| {
                    let now = if read.looping {
                        self.sources.loop_state(&read.path, &read.zone)
                    } else {
                        self.sources.simulation(&read.path, &read.zone)
                    };
                    now.as_deref() == read.state.as_ref()
                });
        let refs: Vec<&crate::frame::FrameRef> = cached
            .source
            .frame_values
            .iter()
            .map(|v| &v.reference)
            .collect();
        (unchanged && self.frame.reuse_refs(&refs)).then(|| cached.clone())
    }

    fn set_resource(&mut self, resource: ResourceDecl) {
        self.resources.insert(resource.id().to_owned(), resource);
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

    fn push_node(&mut self, built: Built) -> usize {
        self.nodes.push(built);
        self.nodes.len() - 1
    }

    /// The loops a frame value depends on the iteration of, or the texture sizes of.
    fn ref_loops(&mut self, refs: &[crate::frame::FrameRef], into: &mut Inside) {
        for reference in refs {
            let needs = self.deps.deps(self.frame, reference);
            into.extend(needs.loops.iter().cloned());
            for id in &needs.textures {
                let Some(source) = self.sources.by_id(id) else {
                    continue;
                };
                self.include(&source);
                into.extend(self.inside_of_source(&source));
            }
        }
    }

    fn arg_loops(&mut self, arg: &FrameArg, into: &mut Inside) {
        if let FrameArg::Frame(reference) = arg {
            self.ref_loops(std::slice::from_ref(reference), into);
        }
    }

    fn size_loops(&mut self, size: &TextureSize, into: &mut Inside) {
        match size {
            TextureSize::Pixels { width, height } => {
                self.arg_loops(width, into);
                self.arg_loops(height, into);
            }
            TextureSize::Scale { scale, of } => {
                self.arg_loops(scale, into);
                if let SizeBase::Resource(resource) = of
                    && let Some(loops) = self.inside_of_resource.get(resource)
                {
                    into.extend(loops.iter().cloned());
                }
            }
        }
    }

    /// The loops a pass reading `source` is inside of.
    fn inside_of_source(&mut self, source: &TextureSource) -> Inside {
        let mut inside = Inside::new();
        match source {
            TextureSource::Loop(item) => {
                let id = item.loop_ref.id();
                if item.read == LoopRead::Final {
                    if let Some(&index) = self.loops.get(&id)
                        && let Built::Loop(l) = &self.nodes[index]
                    {
                        inside.extend(l.inside.iter().cloned());
                    }
                } else {
                    inside.insert(id);
                }
            }
            TextureSource::Media { time, .. } => {
                if let Some(time) = time {
                    self.arg_loops(time, &mut inside);
                }
            }
            TextureSource::Render { id, size, .. } => {
                if let Some(loops) = self.inside_of_resource.get(id) {
                    inside.extend(loops.iter().cloned());
                }
                self.size_loops(size, &mut inside);
            }
            TextureSource::State { size, .. } => self.size_loops(size, &mut inside),
            TextureSource::Empty => {}
        }
        inside
    }

    /// Declares a texture a pass reads, and adds the passes making it before the one reading it.
    fn include(&mut self, source: &TextureSource) {
        self.set_resource(resource_of(source));
        match source {
            TextureSource::Render {
                id,
                size,
                mips,
                target,
                draw,
                ..
            } => match draw {
                Some(draw) => {
                    let ids: Vec<String> = draw.run.iter().map(|i| i.id.clone()).collect();
                    self.visit(
                        format!("textures:{}", ids.join(",")),
                        ids,
                        Some(ShaderTarget::RenderTexture(RenderTextureTarget {
                            path: draw.path.clone(),
                            node: draw.node.clone(),
                            items: draw.run.clone(),
                        })),
                        None,
                        None,
                        Some(size.clone()),
                        draw.like.as_deref().cloned(),
                    );
                    for item in &draw.run {
                        self.set_resource(ResourceDecl::Transient {
                            id: item.id.clone(),
                            size: size.clone(),
                            format: item.format,
                            mips: *mips,
                        });
                    }
                }
                None => {
                    self.visit(
                        id.clone(),
                        vec![id.clone()],
                        Some(ShaderTarget::Socket(target.clone())),
                        None,
                        None,
                        Some(size.clone()),
                        None,
                    );
                }
            },
            TextureSource::State {
                simulation,
                texture,
                read,
                ..
            } => {
                if let Some(items) = self.run_of(simulation, texture) {
                    // What's read as the previous frame's state is the last frame's step, so
                    // it has to be stepped every frame, read as its current state or not.
                    if *read == StateRead::Previous {
                        self.visit_simulation(simulation, SimulationStage::Start, &items);
                    }
                    self.visit_simulation(simulation, SimulationStage::Step, &items);
                }
            }
            TextureSource::Loop(item) => self.visit_loop(&item.loop_ref),
            TextureSource::Media { .. } | TextureSource::Empty => {}
        }
    }

    /// Generates the pass of `key`, unless it's already there, and adds it to
    /// the list `place` names, else to the body of the innermost loop it's in.
    /// Returns the loops it's inside of.
    #[allow(clippy::too_many_arguments)]
    fn visit(
        &mut self,
        key: String,
        writes: Vec<String>,
        target: Option<ShaderTarget>,
        simulation: Option<PassSimulation>,
        place: Option<Place>,
        target_size: Option<TextureSize>,
        // A texture the pass doesn't read, but its size follows.
        sized_by: Option<TextureSource>,
    ) -> Inside {
        if let Some(done) = self.visited.get(&key) {
            return done.clone();
        }
        // Reached again through what it reads: nothing of a cycle is inside anything.
        self.visited.insert(key.clone(), Inside::new());
        let size = target_size.clone().unwrap_or(CANVAS_SIZE);
        let pass = match self.reused_pass(&key, target.as_ref(), &size, sized_by.as_ref()) {
            Some(pass) => pass,
            None => {
                let generated = generate_shader_with(
                    self.graph,
                    self.options,
                    self.sources,
                    target.as_ref(),
                    &size,
                    self.frame,
                    &mut self.memo,
                );
                match generated {
                    Ok(generated) => Rc::new(CachedPass {
                        wire: WireText::default(),
                        target: target.clone(),
                        target_size: size,
                        sized_by: sized_by.clone(),
                        source: Rc::new(generated),
                    }),
                    Err(error) => {
                        self.fail(error);
                        return Inside::new();
                    }
                }
            }
        };
        self.passes.insert(key.clone(), pass.clone());
        let generated = &*pass.source;
        let read: Vec<TextureSource> = generated
            .textures
            .iter()
            .map(|t| t.source.clone())
            .collect();
        let inputs: Vec<TextureSource> = read.iter().cloned().chain(sized_by.clone()).collect();
        for source in &inputs {
            self.include(source);
        }
        let mut inside = Inside::new();
        for source in &inputs {
            inside.extend(self.inside_of_source(source));
        }
        let mut frame_refs = Vec::new();
        for value in &generated.frame_values {
            frame_refs.push(value.reference.clone());
        }
        self.ref_loops(&frame_refs, &mut inside);
        self.size_loops(&target_size.unwrap_or(CANVAS_SIZE), &mut inside);
        self.visited.insert(key.clone(), inside.clone());
        for id in &writes {
            self.inside_of_resource.insert(id.clone(), inside.clone());
        }
        for (name, value) in &generated.uniforms {
            self.uniforms.insert(name.clone(), value.clone());
        }
        for (name, input) in &generated.uniform_inputs {
            self.uniform_inputs.insert(name.clone(), input.clone());
        }
        let program = build_program(
            &generated.fragment,
            &generated.uniforms,
            &super::program::ProgramParts {
                textures: &generated.textures,
                samplers: &generated.samplers,
                targets: generated.targets.as_deref(),
                frame_values: &generated.frame_values,
            },
        );
        let simulation = simulation.or_else(|| {
            generated
                .simulation
                .clone()
                .map(|id| PassSimulation { id, stage: None })
        });
        let node = self.push_node(Built::Pass(Box::new(PassDecl {
            id: format!("pass:{key}"),
            program,
            line_map: generated.line_map.clone(),
            reads: read.iter().map(TextureSource::id).collect(),
            writes,
            simulation,
            wire: pass.wire.clone(),
        })));
        match place {
            Some(Place::Loop(index, stage)) => {
                if let Built::Loop(l) = &mut self.nodes[index] {
                    match stage {
                        LoopStage::Start => l.start.push(node),
                        LoopStage::Next => l.next.push(node),
                    }
                }
            }
            None => self.place_in(&inside, node),
        }
        inside
    }

    fn visit_simulation(
        &mut self,
        reference: &SimulationRef,
        stage: SimulationStage,
        items: &[StateItem],
    ) {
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
        self.visit(
            key,
            writes,
            Some(ShaderTarget::Simulation(SimulationTarget {
                simulation: reference.clone(),
                stage,
                items: items.to_vec(),
            })),
            Some(PassSimulation {
                id: reference.id(),
                stage: Some(stage),
            }),
            None,
            first.map(|i| i.size.clone()),
            first.and_then(|i| i.like.as_deref().cloned()),
        );
    }

    /// Builds the loop of a Repeat Passes zone once, as it's first read: its
    /// start and next passes, then the loop itself where its sizes and
    /// iterations allow, after the passes making what they read.
    fn visit_loop(&mut self, reference: &SimulationRef) {
        let id = reference.id();
        if self.loops.contains_key(&id) {
            return;
        }
        let Some(state) = self.sources.loop_state(&reference.path, &reference.zone) else {
            return;
        };
        let Some(instance) = self.sources.instance(&reference.path) else {
            return;
        };
        let Some(input) = instance.doc.node(&reference.zone) else {
            return;
        };
        let iterations = self
            .frame
            .input_arg(&reference.path, &reference.zone, ITERATIONS_HANDLE, 0)
            .unwrap_or_else(|| FrameArg::Literal(stored_iterations(input)));
        let decl = LoopDecl {
            id: id.clone(),
            iterations,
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
            start: Vec::new(),
            body: Vec::new(),
            next: Vec::new(),
        };
        let rank = self.loops.len();
        let index = self.push_node(Built::Loop(Box::new(LoopBuild {
            decl,
            start: Vec::new(),
            body: Vec::new(),
            next: Vec::new(),
            inside: Inside::new(),
            rank,
        })));
        self.loops.insert(id.clone(), index);
        for item in &state.items {
            for read in [LoopRead::Current, LoopRead::Next, LoopRead::Final] {
                self.set_resource(resource_of(&TextureSource::Loop(loop_source(
                    reference, item, read,
                ))));
            }
        }
        let mut inside = Inside::new();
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
                let pass_inside = self.visit(
                    key,
                    writes,
                    Some(ShaderTarget::Loop(LoopTarget {
                        loop_ref: reference.clone(),
                        stage,
                        items: run.clone(),
                    })),
                    None,
                    Some(Place::Loop(index, stage)),
                    first.map(|i| i.size.clone()),
                    first.and_then(|i| i.like.as_deref().cloned()),
                );
                inside.extend(pass_inside);
            }
        }
        if let Some(input) = self.loop_iterations(index) {
            self.arg_loops(&input, &mut inside);
        }
        for item in &state.items {
            self.size_loops(&item.size, &mut inside);
        }
        inside.remove(&id);
        if let Built::Loop(l) = &mut self.nodes[index] {
            l.inside = inside.clone();
        }
        self.place_in(&inside, index);
    }

    fn loop_iterations(&self, index: usize) -> Option<FrameArg> {
        match &self.nodes[index] {
            Built::Loop(l) => Some(l.decl.iterations.clone()),
            Built::Pass(_) => None,
        }
    }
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

/// `generate_render_plan`, reusing the frame values and the passes' shaders
/// of an earlier plan (with what it gave to reuse) where nothing they're made
/// from changed since, and giving what a later plan can reuse of this one.
pub fn generate_render_plan_reusing<'g>(
    graph: CodegenGraph<'g>,
    options: &ShaderOptions,
    previous: Option<(&'g PlanReuse, &'g RenderPlan)>,
) -> Result<(RenderPlan, PlanReuse), CodegenError> {
    let sources = Rc::new(TextureSources::new(graph));
    let frame = FrameCompiler::reusing(
        graph,
        sources.clone(),
        FrameCompilerOptions {
            uniform_scopes: options.uniform_scopes.clone(),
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
        uniforms: FxIndexMap::default(),
        uniform_inputs: FxIndexMap::default(),
        visited: FxHashMap::default(),
        inside_of_resource: FxHashMap::default(),
        loops: FxHashMap::default(),
        error: None,
    };
    builder.visit(
        PLAN_TARGET.to_owned(),
        vec![PLAN_TARGET.to_owned()],
        None,
        None,
        None,
        None,
        None,
    );
    if let Some(error) = builder.error.take() {
        return Err(error);
    }
    // Frame values may read the size of a texture no pass reads.
    for source in frame.sized_textures() {
        if !builder.resources.contains_key(&source.id()) {
            builder.resources.insert(source.id(), resource_of(&source));
        }
    }
    for (name, value) in frame.uniforms() {
        builder.uniforms.insert(name, value);
    }
    for (name, input) in frame.uniform_inputs() {
        builder.uniform_inputs.insert(name, input);
    }
    let passes = build_tree(&builder.nodes, &builder.top);
    let program = frame.take_program();
    let mut frame_reuse = frame.take_reuse(&program);
    frame_reuse.deps = builder.deps.take();
    let reuse = PlanReuse {
        frame: frame_reuse,
        passes: builder.passes,
    };
    Ok((
        RenderPlan {
            resources: builder.resources.into_values().collect(),
            passes,
            uniforms: builder.uniforms.into_iter().collect(),
            uniform_inputs: builder.uniform_inputs.into_iter().collect(),
            frame: program,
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
        })
        .collect()
}
