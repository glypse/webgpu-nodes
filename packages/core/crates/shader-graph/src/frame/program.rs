use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use super::analysis::{FrameValueAnalysis, Read};
use super::reuse::{FrameReuse, Kept, Reusing};
use super::upstream::visit_upstream;
use crate::assets::frame_interval;
use crate::codegen::{
    CodegenGraph, UniformId, UniformInput, UniformNames, UniformTable, UniformValue, ident_suffix,
    param_value, uniform_name, uniform_value,
};
use crate::given::given_inputs;
use crate::graph::{GROUP_INPUT, GraphNode, NODE_GROUP, REROUTE, ROOT_ID};
use crate::nodes::block::BLOCK_TO_FRAME;
use crate::nodes::cpu::kernel_cpu;
use crate::nodes::cpu::{Kernel, convert, stored_value};
use crate::nodes::live::{
    CURSOR, DEAD_ZONE, DEVICE_INDEX, GAMEPAD, TOUCH, cursor_button_name, gamepad_button_name,
};
use crate::nodes::tracking::{
    BODY_POINT, BODY_POINTS, BODY_TRACKING, FACE_EXPRESSION, MAX_PEOPLE, PERSON, POINT_CONFIDENCE,
    POINT_DEPTH, POINT_METRES, POINT_NUMBER, POINT_POSITION, POINT_SEEN, POINTS_COUNT, TRACKING,
    expression_index, point_choice, points_set,
};
use crate::nodes::{
    BUFFER_INPUT, BUFFER_LENGTH, TEXTURE_SIZE, TEXTURE_SIZE_LEVEL, VIDEO, VIDEO_INTERVAL,
    is_video_metadata, registered,
};
use crate::passes::{
    BufferSource, FrameArg, FrameSizing, Instance, OutputTable, SimulationRef, Size, TextureSource,
    TextureSources, iteration_source,
};
use crate::types::{
    CpuCtx, CpuFn, CpuInputs, NodeData, NodeInputDef, NodeParam, ResolvedNodeTypes, ScalarKind,
    Value, WgslType, input_control, make_type,
};
use crate::zones::{
    ITERATION_HANDLE, ITERATIONS_HANDLE, PASS_REPEAT_INPUT, REPEAT_INPUT, ZoneKind, zone_items,
    zone_kind_of, zone_max_iterations,
};
use frame_ir::live as live_names;
use frame_ir::tracking::{self, FACE_POINTS, PointChoice, Set};

/// Where a frame program reads what only the runtime knows.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FrameSource {
    Time,
    Delta,
    Frame,
    Canvas,
    PassSize,
    /// The iteration of a loop of the plan, by the loop's id.
    Iteration(String),
    /// The size of a resource, by id, and how many mip levels it has.
    TextureSize(String),
    /// The length of a buffer resource, by id.
    BufferLength(String),
    /// The value of a Block to Frame node, by its id.
    Block(String),
    /// A live value the host measures, by its name (`frame_ir::live` says what names are): one
    /// number, which is its default until the host gives one.
    Live(String),
    /// An input value that's a uniform, so editing it doesn't recompile.
    Uniform(UniformId),
}

impl fmt::Display for FrameSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Time => f.write_str("time"),
            Self::Delta => f.write_str("delta"),
            Self::Frame => f.write_str("frame"),
            Self::Canvas => f.write_str("canvas"),
            Self::PassSize => f.write_str("pass-size"),
            Self::Iteration(id) => write!(f, "iteration:{id}"),
            Self::TextureSize(id) => write!(f, "texture-size:{id}"),
            Self::BufferLength(id) => write!(f, "buffer-length:{id}"),
            Self::Block(id) => write!(f, "block:{id}"),
            Self::Live(name) => write!(f, "live:{name}"),
            Self::Uniform(id) => match crate::codegen::uniform_names::current() {
                Some(names) => names.with_name(*id, |name| write!(f, "uniform:{name}")),
                None => write!(f, "uniform:#{}", id.index()),
            },
        }
    }
}

impl Serialize for FrameSource {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl FrameSource {
    /// The inverse of `Display`.
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "time" => Self::Time,
            "delta" => Self::Delta,
            "frame" => Self::Frame,
            "canvas" => Self::Canvas,
            "pass-size" => Self::PassSize,
            _ => {
                if let Some(id) = text.strip_prefix("iteration:") {
                    Self::Iteration(id.to_owned())
                } else if let Some(id) = text.strip_prefix("texture-size:") {
                    Self::TextureSize(id.to_owned())
                } else if let Some(id) = text.strip_prefix("buffer-length:") {
                    Self::BufferLength(id.to_owned())
                } else if let Some(id) = text.strip_prefix("block:") {
                    Self::Block(id.to_owned())
                } else if let Some(name) = text.strip_prefix("live:") {
                    Self::Live(name.to_owned())
                } else {
                    let name = text.strip_prefix("uniform:")?;
                    Self::Uniform(crate::codegen::uniform_names::current()?.intern(name))
                }
            }
        })
    }
}

impl<'de> Deserialize<'de> for FrameSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text)
            .ok_or_else(|| serde::de::Error::custom(format!("not a frame source: {text}")))
    }
}

thread_local! {
    static VALUE: Rc<str> = Rc::from("value");
}

/// The output named `value`, which nearly every step has, shared.
fn value_output() -> Rc<str> {
    VALUE.with(Rc::clone)
}

/// An output's name, as a reference holds it.
fn output_name(name: &str) -> Rc<str> {
    if name == "value" {
        value_output()
    } else {
        Rc::from(name)
    }
}

/// An output of a step of a frame program, or one component of it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FrameRef {
    pub step: usize,
    pub output: Rc<str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<usize>,
}

/// What an input reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum InputFrom {
    Literal {
        literal: Value,
    },
    Ref {
        #[serde(rename = "ref")]
        reference: FrameRef,
    },
    Source {
        source: FrameSource,
    },
    Loop {
        #[serde(rename = "loop")]
        loop_id: String,
        item: String,
    },
}

/// What a step reads, and the type of the value read: a step converts it to
/// the type it wants as WGSL does (a float saturates to an integer).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameInput {
    #[serde(rename = "type")]
    pub ty: WgslType,
    #[serde(flatten)]
    pub from: InputFrom,
}

impl FrameInput {
    pub fn literal(value: Value, ty: WgslType) -> Self {
        Self {
            ty,
            from: InputFrom::Literal { literal: value },
        }
    }

    pub fn source(source: FrameSource, ty: WgslType) -> Self {
        Self {
            ty,
            from: InputFrom::Source { source },
        }
    }
}

/// A node's CPU implementation, kept by the step computed with it. Not
/// serialised: the runtime finds it from the node's type.
#[derive(Clone)]
pub struct CpuHandle(pub CpuFn);

impl Default for CpuHandle {
    /// A program read back from JSON has no evaluator until its steps get theirs.
    fn default() -> Self {
        Self(Arc::new(|_| BTreeMap::new()))
    }
}

impl fmt::Debug for CpuHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CpuFn")
    }
}

impl PartialEq for CpuHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A node's arithmetic, kept by the step computed with it when the node has
/// one: its CPU implementation is built from it, and a compiled program runs
/// it without allocating. Not serialised, like `CpuHandle`.
#[derive(Clone, Copy, Default)]
pub struct KernelHandle(pub Option<Kernel>);

impl fmt::Debug for KernelHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() { "Kernel" } else { "None" })
    }
}

impl PartialEq for KernelHandle {
    /// The kernel follows from the node's type and data, which steps compare.
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

/// The input shape the runtime reads: the fields it sees of a node input.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InputDefJson<'a> {
    id: &'a str,
    label: &'a str,
    types: &'a [WgslType],
    #[serde(skip_serializing_if = "Option::is_none")]
    family: Option<&'a str>,
    #[serde(skip_serializing_if = "is_false")]
    variadic: bool,
    #[serde(skip_serializing_if = "is_false")]
    frame: bool,
    #[serde(skip_serializing_if = "is_false")]
    fallback: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[allow(clippy::ptr_arg)]
fn serialize_inputs<S: Serializer>(
    defs: &Rc<Vec<NodeInputDef>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(defs.iter().map(|d| InputDefJson {
        id: &d.id,
        label: &d.label,
        types: &d.types,
        family: d.family.as_deref(),
        variadic: d.variadic,
        frame: d.frame,
        fallback: d.fallback,
    }))
}

/// A node computed by its descriptor's `cpu`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeStep {
    #[serde(rename = "type")]
    pub node_type: String,
    #[serde(skip)]
    pub cpu: CpuHandle,
    #[serde(skip)]
    pub kernel: KernelHandle,
    pub data: Rc<NodeData>,
    pub input_types: Rc<BTreeMap<String, WgslType>>,
    pub output_types: Rc<BTreeMap<String, WgslType>>,
    pub output_type: WgslType,
    #[serde(
        serialize_with = "serialize_inputs",
        deserialize_with = "deserialize_inputs"
    )]
    pub resolved_inputs: Rc<Vec<NodeInputDef>>,
    pub inputs: BTreeMap<String, FrameInput>,
    pub operands: BTreeMap<String, Vec<FrameInput>>,
    /// The node's params by key: uniforms where its inputs are, as codegen makes them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, FrameInput>,
    /// The inputs something feeds.
    pub present: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InputDefDe {
    id: String,
    label: String,
    types: Vec<WgslType>,
    #[serde(default)]
    family: Option<String>,
    #[serde(default)]
    variadic: bool,
    #[serde(default)]
    frame: bool,
    #[serde(default)]
    fallback: bool,
}

fn deserialize_inputs<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Rc<Vec<NodeInputDef>>, D::Error> {
    let defs = Vec::<InputDefDe>::deserialize(deserializer)?;
    Ok(Rc::new(
        defs.into_iter()
            .map(|d| NodeInputDef {
                id: d.id,
                label: d.label,
                types: d.types,
                family: d.family,
                variadic: d.variadic,
                control: None,
                frame: d.frame,
                fallback: d.fallback,
            })
            .collect(),
    ))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RepeatItem {
    pub id: String,
    #[serde(rename = "type")]
    pub ty: WgslType,
    pub initial: FrameInput,
    pub next: FrameInput,
}

/// A repeat zone run on the CPU: its body is the steps naming `id` as their loop.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RepeatStep {
    pub id: String,
    pub iterations: FrameInput,
    pub max: u32,
    pub items: Vec<RepeatItem>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum StepKind {
    Node(Box<NodeStep>),
    Repeat(RepeatStep),
    /// A source or loop value given as an output, `value`, converted to `ty` if given.
    Read {
        input: FrameInput,
        #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
        ty: Option<WgslType>,
    },
    /// A texture's size at a mip level (`size`), the step from one texel to the
    /// next (`texel`) and how many levels it has (`levels`).
    Texel {
        size: FrameInput,
        #[serde(skip_serializing_if = "Option::is_none")]
        level: Option<FrameInput>,
    },
}

/// What a step reads that a walk over a program follows, in the order `step_inputs` meets them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dep {
    /// An earlier step, by number.
    Step(u32),
    Uniform(UniformId),
}

/// A step's `Dep`s, listed once when it is made.
#[derive(Clone)]
struct Reads {
    list: Box<[Dep]>,
    /// Whether some input reads what a `Dep` can't say: an iteration, a texture's size or a
    /// buffer's length.
    named: bool,
}

impl Reads {
    fn of(kind: &StepKind) -> Self {
        let mut list = Vec::new();
        let mut named = false;
        for input in kind_inputs(kind) {
            match &input.from {
                InputFrom::Ref { reference } => list.push(Dep::Step(reference.step as u32)),
                InputFrom::Source { source } => match source {
                    FrameSource::Uniform(name) => list.push(Dep::Uniform(*name)),
                    FrameSource::Iteration(_)
                    | FrameSource::TextureSize(_)
                    | FrameSource::BufferLength(_) => named = true,
                    _ => {}
                },
                _ => {}
            }
        }
        Self {
            list: list.into_boxed_slice(),
            named,
        }
    }
}

/// A step of a frame program. Its kind is private so that what it reads, listed when it is made,
/// can't go stale: a step is made by `new` or read back, and never changes what it reads.
#[derive(Clone, Serialize, Deserialize)]
#[serde(from = "StepWire")]
pub struct FrameStep {
    /// The repeat step whose body it's in, which runs it instead of the program.
    #[serde(rename = "loop", skip_serializing_if = "Option::is_none")]
    pub loop_id: Option<String>,
    #[serde(flatten)]
    kind: StepKind,
    #[serde(skip)]
    reads: Reads,
}

#[derive(Deserialize)]
struct StepWire {
    #[serde(rename = "loop", default)]
    loop_id: Option<String>,
    #[serde(flatten)]
    kind: StepKind,
}

impl From<StepWire> for FrameStep {
    fn from(wire: StepWire) -> Self {
        Self::new(wire.loop_id, wire.kind)
    }
}

impl PartialEq for FrameStep {
    fn eq(&self, other: &Self) -> bool {
        self.loop_id == other.loop_id && self.kind == other.kind
    }
}

impl fmt::Debug for FrameStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameStep")
            .field("loop_id", &self.loop_id)
            .field("kind", &self.kind)
            .finish()
    }
}

impl FrameStep {
    pub fn new(loop_id: Option<String>, kind: StepKind) -> Self {
        let reads = Reads::of(&kind);
        Self {
            loop_id,
            kind,
            reads,
        }
    }

    pub fn kind(&self) -> &StepKind {
        &self.kind
    }

    /// The steps and uniforms it reads, in the order of `step_inputs`.
    pub(crate) fn reads(&self) -> &[Dep] {
        &self.reads.list
    }

    /// Whether it reads an iteration, a texture's size or a buffer's length, which `reads` leaves
    /// out.
    pub(crate) fn reads_named(&self) -> bool {
        self.reads.named
    }

    /// Whether the list of what it reads is what its kind reads now.
    #[cfg(test)]
    pub(crate) fn reads_are_current(&self) -> bool {
        let now = Reads::of(&self.kind);
        now.list == self.reads.list && now.named == self.reads.named
    }

    /// Gives a node step the evaluator and kernel of its type's descriptor, which the JSON form
    /// doesn't carry. What it reads stays as it was.
    fn restore_evaluator(&mut self) -> Result<(), RestoreError> {
        if let StepKind::Node(node) = &mut self.kind {
            let no_evaluator = || RestoreError::NoEvaluator(node.node_type.clone());
            let descriptor = registered(&node.node_type).ok_or_else(no_evaluator)?;
            let cpu = descriptor.cpu.clone().ok_or_else(no_evaluator)?;
            node.cpu = CpuHandle(cpu);
            node.kernel = KernelHandle(descriptor.kernel.as_ref().map(|k| k(&node.data)));
        }
        Ok(())
    }
}

/// The frame values a plan needs, as steps each reading only earlier ones
/// (or the body of the loop they're in).
#[derive(Clone, Debug, Default)]
pub struct FrameProgram {
    /// Shared with the programs of later plans that reuse them.
    pub steps: Vec<Rc<FrameStep>>,
    /// The names of the uniforms the steps read, which they hold by number.
    pub names: Rc<UniformNames>,
}

#[derive(Serialize)]
struct ProgramOut<'a> {
    steps: &'a [Rc<FrameStep>],
}

#[derive(Deserialize)]
struct ProgramIn {
    steps: Vec<Rc<FrameStep>>,
}

impl Serialize for FrameProgram {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let _writing = crate::codegen::uniform_names::Writing::with(&self.names);
        ProgramOut { steps: &self.steps }.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FrameProgram {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let names = UniformNames::new();
        let _writing = crate::codegen::uniform_names::Writing::with(&names);
        let ProgramIn { steps } = ProgramIn::deserialize(deserializer)?;
        Ok(Self { steps, names })
    }
}

impl FrameProgram {
    pub fn new(steps: Vec<FrameStep>) -> Self {
        Self {
            steps: steps.into_iter().map(Rc::new).collect(),
            names: UniformNames::new(),
        }
    }

    /// Runs `f`, in which a step of this program serialises its uniforms by name, as the program
    /// does.
    pub fn with_names<R>(&self, f: impl FnOnce() -> R) -> R {
        let _writing = crate::codegen::uniform_names::Writing::with(&self.names);
        f()
    }

    /// Every input the program reads, in step order.
    pub fn inputs(&self) -> impl Iterator<Item = &FrameInput> {
        self.steps.iter().flat_map(|step| step_inputs(step))
    }

    /// Gives each node step its CPU evaluator again, which the JSON form
    /// doesn't carry: a program read back by type name gets the registry's.
    pub fn restore_evaluators(&mut self) -> Result<(), RestoreError> {
        for step in &mut self.steps {
            Rc::make_mut(step).restore_evaluator()?;
        }
        Ok(())
    }
}

/// A program read back from JSON names node types whose evaluators the registry must supply.
#[derive(Debug, Error)]
pub enum RestoreError {
    #[error("no evaluator for the node type \"{0}\"")]
    NoEvaluator(String),
}

/// What values of a frame program read that changes while a frame is drawn, or that passes make.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct FrameDependencies {
    /// The loops whose iteration they read.
    pub loops: BTreeSet<String>,
    /// The resources whose size they read.
    pub textures: BTreeSet<String>,
    /// The block-rate values reduced to frame values they read.
    pub blocks: BTreeSet<String>,
    /// The live values they read, by name.
    pub live: BTreeSet<String>,
}

pub type IterationOf<'a> = dyn Fn(&str) -> Option<f64> + 'a;
pub type TextureSizeOf<'a> = dyn Fn(&str) -> Option<(Size, Option<u32>)> + 'a;
pub type BlockOf<'a> = dyn Fn(&str) -> Option<f64> + 'a;
/// The value a host gave a live value, by name: none until it gives one, which reads as the
/// default (`frame_ir::live::default_of`).
pub type LiveOf<'a> = dyn Fn(&str) -> Option<f64> + 'a;

/// What a frame program's sources are while a pass is drawn.
#[derive(Default)]
pub struct FrameEnv<'a> {
    pub time: f64,
    pub delta: f64,
    pub frame: f64,
    pub canvas: Size,
    /// The size of the pass being drawn.
    pub pass_size: Size,
    /// The current iteration of each loop of the plan, by id.
    pub iteration: Option<&'a IterationOf<'a>>,
    /// The size of a resource's texture, by id, and how many mip levels it has (one without).
    pub texture_size: Option<&'a TextureSizeOf<'a>>,
    /// The value of each Block to Frame node at this frame, by node id.
    pub blocks: Option<&'a BlockOf<'a>>,
    /// The live values at this frame, by name.
    pub live: Option<&'a LiveOf<'a>>,
    /// The values of uniform inputs, by name.
    pub uniforms: &'a [(String, UniformValue)],
}

/// The steps a step reads.
// An iterator: every walk over a program calls this for each of thousands of steps.
pub fn step_inputs(step: &FrameStep) -> impl Iterator<Item = &FrameInput> {
    kind_inputs(&step.kind)
}

fn kind_inputs(kind: &StepKind) -> impl Iterator<Item = &FrameInput> {
    let (node, pair, repeat) = match kind {
        StepKind::Node(node) => (Some(node), [None, None], None),
        StepKind::Read { input, .. } => (None, [Some(input), None], None),
        StepKind::Texel { size, level } => (None, [Some(size), level.as_ref()], None),
        StepKind::Repeat(repeat) => (None, [Some(&repeat.iterations), None], Some(repeat)),
    };
    node.into_iter()
        .flat_map(|node| {
            node.inputs
                .values()
                .chain(node.operands.values().flatten())
                .chain(node.params.values())
        })
        .chain(pair.into_iter().flatten())
        .chain(
            repeat
                .into_iter()
                .flat_map(|r| r.items.iter().flat_map(|i| [&i.initial, &i.next])),
        )
}

/// What the values `refs` of `program` depend on, through the steps they read.
pub fn frame_dependencies(program: &FrameProgram, refs: &[FrameRef]) -> FrameDependencies {
    let mut found = FrameDependencies::default();
    let mut seen = FxHashSet::default();
    let mut stack: Vec<usize> = refs.iter().map(|r| r.step).collect();
    while let Some(index) = stack.pop() {
        if !seen.insert(index) {
            continue;
        }
        let Some(step) = program.steps.get(index) else {
            continue;
        };
        for input in step_inputs(step) {
            match &input.from {
                InputFrom::Ref { reference } => stack.push(reference.step),
                InputFrom::Source {
                    source: FrameSource::Iteration(id),
                } => {
                    found.loops.insert(id.clone());
                }
                InputFrom::Source {
                    source: FrameSource::TextureSize(id),
                } => {
                    found.textures.insert(id.clone());
                }
                InputFrom::Source {
                    source: FrameSource::Block(id),
                } => {
                    found.blocks.insert(id.clone());
                }
                InputFrom::Source {
                    source: FrameSource::Live(name),
                } => {
                    found.live.insert(name.clone());
                }
                _ => {}
            }
        }
    }
    found
}

/// The steps each loop of a program runs, those of loops nested in it
/// included, by loop id. Found once per program: evaluating it again needs
/// only these.
pub type LoopBodies = FxHashMap<String, Vec<usize>>;

/// The `LoopBodies` of a program.
pub fn loop_bodies(program: &FrameProgram) -> LoopBodies {
    let mut direct: FxHashMap<&str, Vec<usize>> = FxHashMap::default();
    for (index, step) in program.steps.iter().enumerate() {
        if let Some(loop_id) = &step.loop_id {
            direct.entry(loop_id).or_default().push(index);
        }
    }
    let mut bodies = FxHashMap::default();
    for loop_id in direct.keys().copied() {
        collect_body(loop_id, &direct, program, &mut bodies);
    }
    bodies
}

fn collect_body<'p>(
    loop_id: &'p str,
    direct: &FxHashMap<&'p str, Vec<usize>>,
    program: &'p FrameProgram,
    bodies: &mut FxHashMap<String, Vec<usize>>,
) -> Vec<usize> {
    if let Some(done) = bodies.get(loop_id) {
        return done.clone();
    }
    // A loop named inside its own body would be a malformed program; this stops it.
    bodies.insert(loop_id.to_owned(), Vec::new());
    let mut all = Vec::new();
    for &index in direct.get(loop_id).into_iter().flatten() {
        all.push(index);
        if let Some(FrameStep {
            kind: StepKind::Repeat(repeat),
            ..
        }) = program.steps.get(index).map(|s| &**s)
        {
            all.extend(collect_body(&repeat.id, direct, program, bodies));
        }
    }
    bodies.insert(loop_id.to_owned(), all.clone());
    all
}

/// How each step's value is kept between runs (see `frame_ir::Reuse`). A frame step that reads
/// only the canvas, uniforms, literals and stable steps is `Stable`: it's the same for every frame
/// until one of those changes, so the player keeps it across frames. A repeat is never stable.
pub fn frame_reuse(program: &FrameProgram, bodies: &LoopBodies) -> Vec<frame_ir::Reuse> {
    frame_reuse_after(program, bodies, &[])
}

/// `frame_reuse` of the steps after the first `prefix.len()`, whose `Reuse` is given: steps read
/// only earlier ones, so it is theirs as long as none is in a loop or a repeat, which a loop's
/// body (steps after it) can change. Gives the later steps' alone.
pub fn frame_reuse_after(
    program: &FrameProgram,
    bodies: &LoopBodies,
    prefix: &[frame_ir::Reuse],
) -> Vec<frame_ir::Reuse> {
    let count = program.steps.len();
    let from = prefix.len().min(count);
    let mut varies = vec![false; count];
    let mut stable = vec![false; count];
    for (at, reuse) in prefix.iter().enumerate().take(from) {
        varies[at] = *reuse == frame_ir::Reuse::Varies;
        stable[at] = *reuse == frame_ir::Reuse::Stable;
    }
    for (index, step) in program.steps.iter().enumerate().skip(from) {
        varies[index] = varies_by(bodies, index, step, &varies);
    }
    let mut out = Vec::with_capacity(count - from);
    for (index, step) in program.steps.iter().enumerate().skip(from) {
        let constant = step.loop_id.is_none() && !varies[index];
        if constant && !matches!(step.kind, StepKind::Repeat(_)) {
            stable[index] = step_inputs(step).all(|input| match &input.from {
                InputFrom::Source { source } => {
                    matches!(source, FrameSource::Canvas | FrameSource::Uniform(_))
                }
                InputFrom::Ref { reference } => {
                    stable.get(reference.step).copied().unwrap_or(false)
                }
                InputFrom::Literal { .. } => true,
                InputFrom::Loop { .. } => false,
            });
        }
        out.push(match (stable[index], constant) {
            (true, _) => frame_ir::Reuse::Stable,
            (false, true) => frame_ir::Reuse::Frame,
            (false, false) => frame_ir::Reuse::Varies,
        });
    }
    out
}

/// Which steps are the same for a whole frame: those outside loops that
/// don't vary (see `varies_by`).
pub fn frame_constant_steps(program: &FrameProgram, bodies: &LoopBodies) -> Vec<bool> {
    let mut varies = vec![false; program.steps.len()];
    for (index, step) in program.steps.iter().enumerate() {
        varies[index] = varies_by(bodies, index, step, &varies);
    }
    program
        .steps
        .iter()
        .zip(&varies)
        .map(|(step, varies)| step.loop_id.is_none() && !varies)
        .collect()
}

/// Whether the step at `index` reads, through the steps it reads (`varies`, of the steps before
/// it), what changes within a frame: the pass size, a loop's iteration or a texture's size. A
/// repeat step varies if its body does. Steps read only earlier ones.
#[inline(always)]
fn varies_by(bodies: &LoopBodies, index: usize, step: &FrameStep, varies: &[bool]) -> bool {
    let reads_varying = |input: &FrameInput| match &input.from {
        InputFrom::Source { source } => matches!(
            source,
            FrameSource::PassSize
                | FrameSource::Iteration(_)
                | FrameSource::TextureSize(_)
                | FrameSource::BufferLength(_)
        ),
        InputFrom::Ref { reference } => varies.get(reference.step).copied().unwrap_or(true),
        InputFrom::Literal { .. } | InputFrom::Loop { .. } => false,
    };
    let mut found = step_inputs(step).any(reads_varying);
    if let StepKind::Repeat(repeat) = &step.kind {
        found |= bodies.get(&repeat.id).into_iter().flatten().any(|&b| {
            // A body step after its repeat step would read something not computed yet.
            b >= index || varies[b]
        });
    }
    found
}

/// How many floats an output slot takes for each value: its length, then its
pub use frame_ir::FRAME_SLOT_WIDTH;

/// What compiling a value gives: where to read it, and whether it varies with anything at runtime.
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledFrameValue {
    pub input: FrameInput,
    pub dynamic: bool,
}

fn literal(value: Value, ty: WgslType) -> CompiledFrameValue {
    CompiledFrameValue {
        input: FrameInput::literal(value, ty),
        dynamic: false,
    }
}

fn source(source: FrameSource, ty: WgslType) -> CompiledFrameValue {
    CompiledFrameValue {
        input: FrameInput::source(source, ty),
        dynamic: true,
    }
}

#[derive(Clone, Debug, Default)]
pub struct FrameCompilerOptions {
    /// The definitions (`ROOT_ID` for the root) whose unlinked input values are uniforms.
    pub uniform_scopes: Vec<String>,
    /// Whether Texture Size may be read (a plan has to know the texture it reads).
    pub texture_size: bool,
}

#[derive(Default)]
struct State {
    steps: Vec<Rc<FrameStep>>,
    dynamics: Vec<bool>,
    /// The steps that read a value of the runtime outside every loop, by what they read: a
    /// value read again is the step that read it.
    runtime_reads: FxHashMap<(FrameSource, WgslType, Option<WgslType>), usize>,
    /// The steps made here that are in no loop, by `step_key`: one equal to a step is that step.
    made: FxHashMap<u64, usize>,
    memo: OutputTable<Option<CompiledFrameValue>>,
    zones: FxHashMap<String, usize>,
    iterations: FxHashMap<String, FrameRef>,
    sized: BTreeMap<String, TextureSource>,
    /// The buffers whose lengths the program reads, by id.
    buffers: BTreeMap<String, BufferSource>,
    uniforms: UniformTable<UniformValue>,
    uniform_inputs: UniformTable<UniformInput>,
    /// Whether each instance's unlinked inputs are uniforms, by `Instance::id`.
    scoped: FxHashMap<u32, bool>,
    /// What node steps share of their node's types, by the types' address
    /// (kept alive here, so an address isn't reused).
    shapes: FxHashMap<usize, (Rc<ResolvedNodeTypes>, StepShape)>,
    /// Node data steps share, by the node's address in the project.
    data: FxHashMap<usize, Rc<NodeData>>,
}

/// The parts of a node's types its steps read, shared between steps.
#[derive(Clone)]
struct StepShape {
    input_types: Rc<BTreeMap<String, WgslType>>,
    output_types: Rc<BTreeMap<String, WgslType>>,
    resolved_inputs: Rc<Vec<NodeInputDef>>,
}

/// Compiles the frame values of a graph into one `FrameProgram`, which
/// shaders' hoisted values and passes' sizes read their numbers from. Values
/// made only of literals are folded while compiling.
pub struct FrameCompiler<'g> {
    graph: CodegenGraph<'g>,
    pub analysis: FrameValueAnalysis<'g>,
    sources: Rc<TextureSources<'g>>,
    uniform_scopes: Vec<String>,
    texture_size: bool,
    state: RefCell<State>,
    reusing: Option<Rc<Reusing<'g>>>,
    /// The names of its uniforms, those of the earlier plan it reuses or its own.
    names: Rc<UniformNames>,
}

impl<'g> FrameCompiler<'g> {
    /// A compiler of the frame values of `sources`' graph, which sizes there then read.
    pub fn new(
        graph: CodegenGraph<'g>,
        sources: Rc<TextureSources<'g>>,
        options: FrameCompilerOptions,
    ) -> Rc<Self> {
        Self::reusing(graph, sources, options, None)
    }

    /// `new`, reading what an earlier plan compiled (its `FrameReuse` and
    /// program) where nothing it was compiled from changed since.
    pub fn reusing(
        graph: CodegenGraph<'g>,
        sources: Rc<TextureSources<'g>>,
        options: FrameCompilerOptions,
        previous: Option<(&'g FrameReuse, &'g FrameProgram)>,
    ) -> Rc<Self> {
        let reusing = previous
            .filter(|(reuse, program)| {
                reuse.fits(
                    graph.project,
                    program,
                    &options.uniform_scopes,
                    options.texture_size,
                )
            })
            .map(|(reuse, program)| Rc::new(Reusing::new(reuse, program)));
        let names = reusing
            .as_ref()
            .map_or_else(UniformNames::new, |r| r.program.names.clone());
        let mut state = State {
            uniforms: UniformTable::with_numbers(names.len()),
            uniform_inputs: UniformTable::with_numbers(names.len()),
            ..State::default()
        };
        if let Some(reusing) = &reusing {
            (state.steps, state.dynamics) = reusing.prefix();
        }
        let analysis = FrameValueAnalysis::reusing(graph, sources.clone(), reusing.clone());
        let compiler = Rc::new(Self {
            reusing,
            names,
            state: RefCell::new(state),
            graph,
            analysis,
            sources: sources.clone(),
            uniform_scopes: options.uniform_scopes,
            texture_size: options.texture_size,
        });
        let sizing: Rc<dyn FrameSizing + 'g> = compiler.clone();
        sources.set_sizing(Rc::downgrade(&sizing));
        compiler
    }

    /// The names of its uniforms.
    pub fn names(&self) -> &Rc<UniformNames> {
        &self.names
    }

    /// The values of the uniforms its program reads.
    pub fn uniforms(&self) -> Vec<(UniformId, UniformValue)> {
        self.state
            .borrow()
            .uniforms
            .iter()
            .map(|(n, v)| (*n, v.clone()))
            .collect()
    }

    /// Runs `f` on the uniforms' values and inputs its program reads, by name in the order made,
    /// without copying them.
    pub fn with_uniforms<R>(
        &self,
        f: impl FnOnce(&UniformTable<UniformValue>, &UniformTable<UniformInput>) -> R,
    ) -> R {
        let state = self.state.borrow();
        f(&state.uniforms, &state.uniform_inputs)
    }

    /// `with_uniforms` and `with_steps` in one borrow: `f` gets the steps, then the uniforms' values
    /// and inputs.
    pub fn with_steps_and_uniforms<R>(
        &self,
        f: impl FnOnce(&[Rc<FrameStep>], &UniformTable<UniformValue>, &UniformTable<UniformInput>) -> R,
    ) -> R {
        let state = self.state.borrow();
        f(&state.steps, &state.uniforms, &state.uniform_inputs)
    }

    /// The inputs the uniforms its program reads are, by uniform name, in the order made.
    pub fn uniform_inputs(&self) -> Vec<(UniformId, UniformInput)> {
        self.state
            .borrow()
            .uniform_inputs
            .iter()
            .map(|(n, i)| (*n, i.clone()))
            .collect()
    }

    /// The textures whose sizes the program reads: they must exist for it to be evaluated.
    pub fn sized_textures(&self) -> Vec<TextureSource> {
        self.state.borrow().sized.values().cloned().collect()
    }

    /// Runs `f` on the steps compiled so far, without copying them.
    pub fn with_steps<R>(&self, f: impl FnOnce(&[Rc<FrameStep>]) -> R) -> R {
        f(&self.state.borrow().steps)
    }

    /// The program of everything compiled so far.
    pub fn program(&self) -> FrameProgram {
        FrameProgram {
            steps: self.state.borrow().steps.clone(),
            names: self.names.clone(),
        }
    }

    /// What reads the earlier plan this one reuses, if any.
    pub fn reuse(&self) -> Option<&Reusing<'g>> {
        self.reusing.as_deref()
    }

    /// Whether the earlier plan's value of an output is kept: nothing reached it, and later
    /// plans may read the steps it is made of.
    pub fn value_kept(&self, instance: &Instance<'g>, node: usize, handle: &str) -> bool {
        self.reusing.as_deref().is_some_and(|reusing| {
            reusing
                .value(self.graph.project, &self.sources, instance, node, handle)
                .is_some()
        })
    }

    /// Whether the node at `node` of `instance` is as the earlier plan found it, nothing an
    /// edit since reaching it: what that plan answered of it, this would.
    pub fn node_unchanged(&self, instance: &Instance<'g>, node: usize) -> bool {
        self.reusing.as_deref().is_some_and(|reusing| {
            reusing.node_unchanged(self.graph.project, &self.sources, instance, node)
        })
    }

    /// Whether the document of `instance` is as the earlier plan had it and nothing reached it
    /// (`Reusing::doc_identical`).
    pub fn doc_identical(&self, instance: &Instance<'g>) -> bool {
        self.reusing.as_deref().is_some_and(|reusing| {
            reusing.doc_identical(self.graph.project, &self.sources, instance)
        })
    }

    /// Whether the steps of `refs`, an earlier plan's, are in this program,
    /// and if so registers the uniforms they read.
    pub fn reuse_refs(&self, refs: &[&FrameRef]) -> bool {
        let Some(reusing) = self.reusing.as_deref() else {
            return false;
        };
        let reusable = &reusing.previous.reusable;
        if !refs
            .iter()
            .all(|r| reusable.get(r.step).copied().unwrap_or(false))
        {
            return false;
        }
        for reference in refs {
            self.import(
                reusing,
                &CompiledFrameValue {
                    input: FrameInput {
                        ty: WgslType::F32,
                        from: InputFrom::Ref {
                            reference: (*reference).clone(),
                        },
                    },
                    dynamic: true,
                },
            );
        }
        true
    }

    /// What the steps an earlier plan compiled, which this program starts
    /// with, were found to depend on.
    pub fn reused_deps(&self) -> Vec<Option<Rc<crate::codegen::FrameDeps>>> {
        self.reusing
            .as_deref()
            .map(Reusing::deps)
            .unwrap_or_default()
    }

    /// What a later plan can reuse of what this compiled into `program`
    /// (taken out with `take_program`). Takes the compiled values out.
    pub fn take_reuse(&self, program: &FrameProgram) -> FrameReuse {
        let mut state = self.state.borrow_mut();
        let kept = Kept {
            sized: std::mem::take(&mut state.sized),
            buffers: std::mem::take(&mut state.buffers),
            memo: std::mem::take(&mut state.memo),
            analysis: self.analysis.take_results(),
            dynamics: std::mem::take(&mut state.dynamics),
            uniforms: std::mem::take(&mut state.uniforms),
            uniform_inputs: std::mem::take(&mut state.uniform_inputs),
        };
        drop(state);
        FrameReuse::new(
            self.graph.project,
            &self.sources,
            program,
            kept,
            (&self.uniform_scopes, self.texture_size),
            self.reusing.as_ref().map(|r| (r.previous, r.program)),
        )
    }

    /// The program of everything compiled, taken out: compiling more then starts a new one.
    pub fn take_program(&self) -> FrameProgram {
        FrameProgram {
            steps: {
                let mut state = self.state.borrow_mut();
                state.made.clear();
                std::mem::take(&mut state.steps)
            },
            names: self.names.clone(),
        }
    }

    /// An output of a node of the document computed at `path`, if it's a frame
    /// value this can compile (not one reading a texture's size, when that's off).
    pub fn compile(&self, path: &[String], node: &str, handle: &str) -> Option<CompiledFrameValue> {
        let instance = self.sources.instance(path)?;
        self.compile_in(&instance, node, handle)
    }

    /// `compile` for a node of an instance already looked up.
    pub fn compile_in(
        &self,
        instance: &Rc<Instance<'g>>,
        node: &str,
        handle: &str,
    ) -> Option<CompiledFrameValue> {
        self.compile_at(instance, instance.doc.node_index(node)?, handle)
    }

    fn compile_at(
        &self,
        instance: &Rc<Instance<'g>>,
        node: usize,
        handle: &str,
    ) -> Option<CompiledFrameValue> {
        self.fill_at(instance, node, handle);
        self.state
            .borrow()
            .memo
            .get(instance.id, node, handle)
            .and_then(Clone::clone)
    }

    /// Whether an output is compiled to a value that varies with what the runtime knows, as
    /// `compile_in` finds, without copying the value.
    pub fn dynamic_in(
        &self,
        instance: &Rc<Instance<'g>>,
        node: &str,
        handle: &str,
    ) -> Option<bool> {
        let node = instance.doc.node_index(node)?;
        self.fill_at(instance, node, handle);
        self.state
            .borrow()
            .memo
            .get(instance.id, node, handle)
            .and_then(|value| value.as_ref().map(|value| value.dynamic))
    }

    /// Compiles an output, unless it is already: what it is is then in the memo.
    fn fill_at(&self, instance: &Rc<Instance<'g>>, node: usize, handle: &str) {
        if self
            .state
            .borrow()
            .memo
            .get(instance.id, node, handle)
            .is_some()
        {
            return;
        }
        if let Some(reusing) = &self.reusing
            && let Some(value) =
                reusing.value(self.graph.project, &self.sources, instance, node, handle)
        {
            if let Some(value) = value {
                self.import(reusing, value);
            }
            self.state
                .borrow_mut()
                .memo
                .insert(instance.id, node, handle, value.clone());
            return;
        }
        let result = if self
            .analysis
            .output_at(instance, Some(node), handle)
            .is_frame()
        {
            self.compile_sources(instance, node);
            self.compile_output(instance, node, handle)
        } else {
            None
        };
        self.state
            .borrow_mut()
            .memo
            .insert(instance.id, node, handle, result);
    }

    /// Registers the uniforms an earlier plan's value reads, through the
    /// steps it reads, which this program starts with.
    fn import(&self, reusing: &Reusing<'g>, value: &CompiledFrameValue) {
        let mut stack = match &value.input.from {
            InputFrom::Ref { reference } => vec![reference.step],
            InputFrom::Source {
                source: FrameSource::Uniform(name),
            } => {
                self.import_uniform(reusing, *name);
                return;
            }
            _ => return,
        };
        let steps = &reusing.program.steps;
        let mut seen = reusing.imported.borrow_mut();
        while let Some(at) = stack.pop() {
            if std::mem::replace(&mut seen[at], true) {
                continue;
            }
            let step = &steps[at];
            // Repeat steps aren't reused.
            if matches!(step.kind(), StepKind::Repeat(_)) {
                continue;
            }
            for dep in step.reads() {
                match *dep {
                    Dep::Step(from) => stack.push(from as usize),
                    Dep::Uniform(name) => self.import_uniform(reusing, name),
                }
            }
            if !step.reads_named() {
                continue;
            }
            match step.kind() {
                StepKind::Node(_) => {}
                StepKind::Read { input, ty } => {
                    if let InputFrom::Source {
                        source: FrameSource::BufferLength(id),
                    } = &input.from
                        && let Some(buffer) = reusing.previous.buffers.get(id)
                    {
                        self.sources.remember_buffer(buffer);
                        if let FrameArg::Frame(length) = buffer.length() {
                            stack.push(length.step);
                        }
                        self.state
                            .borrow_mut()
                            .buffers
                            .entry(id.clone())
                            .or_insert_with(|| buffer.clone());
                    }
                    // As `iteration` makes it, which then gives this one.
                    if let InputFrom::Source {
                        source: FrameSource::Iteration(loop_id),
                    } = &input.from
                        && ty.is_none()
                        && input.ty == WgslType::I32
                    {
                        self.state
                            .borrow_mut()
                            .iterations
                            .entry(loop_id.clone())
                            .or_insert_with(|| FrameRef {
                                step: at,
                                output: value_output(),
                                component: None,
                            });
                    }
                }
                StepKind::Texel { size, .. } => {
                    if let InputFrom::Source {
                        source: FrameSource::TextureSize(id),
                    } = &size.from
                        && let Some(texture) = reusing.previous.sized.get(id)
                    {
                        self.sources.remember(texture);
                        // What its size reads, as resolving it would register.
                        for reference in texture_refs(texture) {
                            stack.push(reference.step);
                        }
                        self.state
                            .borrow_mut()
                            .sized
                            .entry(id.clone())
                            .or_insert_with(|| texture.clone());
                    }
                }
                StepKind::Repeat(_) => {}
            }
        }
    }

    /// Registers a uniform an earlier plan's value reads, as that plan did.
    fn import_uniform(&self, reusing: &Reusing<'g>, name: UniformId) {
        // One this plan registered itself holds the value now, and the earlier plan may not hold
        // it: a step it kept that nothing read is found again by a value read from the same
        // place.
        if self.state.borrow().uniform_inputs.contains_key(&name) {
            return;
        }
        let previous = reusing.previous;
        let Some(input) = previous.uniform_inputs.get(&name) else {
            debug_assert!(
                false,
                "the earlier plan reads a uniform it doesn't hold: {}",
                self.names.name(name)
            );
            return;
        };
        let mut state = self.state.borrow_mut();
        state.uniform_inputs.insert(name, input.clone());
        if let Some(value) = previous.uniforms.get(&name) {
            state.uniforms.insert(name, value.clone());
        }
    }

    /// The links a node's value reads, as (source node index, handle), in the
    /// order of the inputs it reads.
    fn read_links(&self, instance: &Rc<Instance<'g>>, node: usize) -> Vec<(usize, &'g str)> {
        let mut found = Vec::new();
        let mut add = |input: &str| {
            for (e, source) in instance.feeds_at(node) {
                if e.target_handle == input
                    && let Some(source) = source
                {
                    found.push((source, e.source_handle.as_str()));
                }
            }
        };
        match self.analysis.read_by(instance, &instance.doc.nodes()[node]) {
            Read::All => {
                for input in &instance.types(&instance.doc.nodes()[node]).resolved_inputs {
                    add(&input.id);
                }
            }
            Read::Only(ids) => {
                for input in &ids {
                    add(input);
                }
            }
        }
        found
    }

    /// Compiles the frame values a node reads, in the order compiling the node
    /// would reach them, without recursing down a chain of links.
    fn compile_sources(&self, instance: &Rc<Instance<'g>>, node: usize) {
        // Each node's links are found once, though the walk asks for them thrice, and kept in
        // one vector, each node's a range of it.
        struct Links<'g> {
            all: Vec<(usize, &'g str)>,
            ranges: FxHashMap<usize, (usize, usize)>,
        }
        let links = RefCell::new(Links {
            all: Vec::new(),
            ranges: FxHashMap::default(),
        });
        let found = |id: usize| -> (usize, usize) {
            if let Some(&range) = links.borrow().ranges.get(&id) {
                return range;
            }
            let read = self.read_links(instance, id);
            let mut links = links.borrow_mut();
            let start = links.all.len();
            links.all.extend(read);
            let range = (start, links.all.len());
            links.ranges.insert(id, range);
            range
        };
        visit_upstream(
            node,
            |&id: &usize, into: &mut Vec<usize>| {
                let (start, end) = found(id);
                into.extend(links.borrow().all[start..end].iter().map(|(s, _)| *s));
            },
            |&id: &usize| {
                let (start, end) = found(id);
                links.borrow().all[start..end]
                    .iter()
                    .all(|(s, h)| self.state.borrow().memo.contains(instance.id, *s, h))
            },
            |&id: &usize| {
                let (start, end) = found(id);
                // Compiling can find other nodes' links, which `links` isn't borrowed for.
                for at in start..end {
                    let (s, h) = links.borrow().all[at];
                    self.compile_at(instance, s, h);
                }
            },
        );
    }

    /// The program output giving a node's value, when it varies with what the
    /// runtime knows: one a shader can read from the frame block.
    pub fn hoist(&self, path: &[String], node: &str, handle: &str) -> Option<FrameRef> {
        let instance = self.sources.instance(path)?;
        self.hoist_in(&instance, node, handle)
    }

    /// `hoist` for a node of an instance already looked up.
    pub fn hoist_in(
        &self,
        instance: &Rc<Instance<'g>>,
        node: &str,
        handle: &str,
    ) -> Option<FrameRef> {
        let value = self.compile_in(instance, node, handle)?;
        if !value.dynamic {
            return None;
        }
        if let InputFrom::Ref { reference } = &value.input.from {
            return Some(reference.clone());
        }
        Some(self.read(value.input, None))
    }

    /// The same, as a number a plan can carry: a component of the value.
    pub fn arg(
        &self,
        path: &[String],
        node: &str,
        handle: &str,
        component: usize,
    ) -> Option<FrameArg> {
        let value = self.compile(path, node, handle)?;
        Some(self.as_arg(&value, component))
    }

    /// What a node's input reads, as a number a plan can carry: the stored value when unlinked.
    pub fn input_arg(
        &self,
        path: &[String],
        node: &str,
        input: &str,
        component: usize,
    ) -> Option<FrameArg> {
        let instance = self.sources.instance(path)?;
        let index = instance.doc.node_index(node)?;
        let value = self.input(&instance, index, input)?;
        Some(self.as_arg(&value, component))
    }

    /// What an input reads, as a frame value the player takes by its location. A literal (the
    /// input's stored value) is read by a step of the program, so the plan doesn't hold it.
    pub fn input_value_arg(&self, path: &[String], node: &str, input: &str) -> Option<FrameArg> {
        let instance = self.sources.instance(path)?;
        let index = instance.doc.node_index(node)?;
        let value = self.input(&instance, index, input)?;
        if let InputFrom::Literal { .. } = value.input.from {
            let reference = self.read(value.input, None);
            return Some(FrameArg::Frame(FrameRef {
                component: Some(0),
                ..reference
            }));
        }
        Some(self.as_arg(&value, 0))
    }

    /// Whether the value an input of a node reads is dynamic, and the node and output that give
    /// it when it's a link that isn't refused.
    pub fn input_dynamic_in(
        &self,
        instance: &Rc<Instance<'g>>,
        node: usize,
        input: &str,
    ) -> (Option<(String, String)>, Option<bool>) {
        let origin = match instance
            .feeds_at(node)
            .find(|(e, _)| e.target_handle == input)
        {
            Some((edge, source)) if !self.analysis.is_refused_at(instance, edge, source, node) => {
                source
                    .and_then(|at| instance.doc.nodes().get(at))
                    .map(|found| (found.id.clone(), edge.source_handle.clone()))
            }
            _ => None,
        };
        (origin, self.input(instance, node, input).map(|v| v.dynamic))
    }

    /// Whether an input may be a value that varies with what the runtime knows,
    /// found without compiling it: what's compiled for an input that no pass
    /// ends up reading would stay in the plan.
    pub fn input_may_vary_in(&self, instance: &Rc<Instance<'g>>, node: usize, input: &str) -> bool {
        let edge = instance
            .feeds_at(node)
            .find(|(e, _)| e.target_handle == input);
        match edge {
            Some((edge, source)) if !self.analysis.is_refused_at(instance, edge, source, node) => {
                source.is_some_and(|source| {
                    self.analysis
                        .output_at(instance, Some(source), &edge.source_handle)
                        .is_frame()
                })
            }
            _ => {
                let Some(found) = instance.doc.nodes().get(node) else {
                    return false;
                };
                let descriptor = instance.descriptor(found);
                let ty = instance.types(found).input_type(input);
                ty.filter(|t| !t.is_resource()).is_some_and(|ty| {
                    self.scoped(instance)
                        && descriptor
                            .inputs
                            .iter()
                            .find(|i| i.id == input)
                            .is_none_or(|d| input_control(d, ty).is_uniform())
                })
            }
        }
    }

    /// The iteration a loop of the plan is at, for a step or shader to read.
    pub fn iteration(&self, loop_id: &str) -> FrameRef {
        if let Some(known) = self.state.borrow().iterations.get(loop_id) {
            return known.clone();
        }
        let reference = self.push(
            FrameStep::new(
                None,
                StepKind::Read {
                    input: FrameInput::source(
                        FrameSource::Iteration(loop_id.to_owned()),
                        WgslType::I32,
                    ),
                    ty: None,
                },
            ),
            true,
            "value",
        );
        self.state
            .borrow_mut()
            .iterations
            .insert(loop_id.to_owned(), reference.clone());
        reference
    }

    fn as_arg(&self, value: &CompiledFrameValue, component: usize) -> FrameArg {
        match &value.input.from {
            InputFrom::Literal { literal } => {
                FrameArg::Literal(literal.get(component).copied().unwrap_or(0.0))
            }
            InputFrom::Ref { reference } => FrameArg::Frame(FrameRef {
                component: Some(component),
                ..reference.clone()
            }),
            _ => {
                let reference = self.read(value.input.clone(), None);
                FrameArg::Frame(FrameRef {
                    component: Some(component),
                    ..reference
                })
            }
        }
    }

    /// The step's number: that of an equal one the earlier plan or this one has, or a new one's.
    /// A step two nodes give is run once, and has one number for a later plan to find. A loop's
    /// steps stay apart, as its body runs them.
    fn push(&self, step: FrameStep, dynamic: bool, output: &str) -> FrameRef {
        let at = |step| FrameRef {
            step,
            output: output_name(output),
            component: None,
        };
        let key = (step.loop_id.is_none() && !matches!(step.kind, StepKind::Repeat(_)))
            .then(|| super::reuse::step_key(&step));
        if let (Some(reusing), Some(key)) = (&self.reusing, key)
            && let Some(kept) = reusing.same_step(&step, key, dynamic)
        {
            // What the step reads was registered as its values were found, as for a new one.
            return at(kept);
        }
        let mut state = self.state.borrow_mut();
        let new = state.steps.len();
        if let Some(key) = key {
            if let Some(&known) = state.made.get(&key)
                && *state.steps[known] == step
                && state.dynamics[known] == dynamic
            {
                return at(known);
            }
            state.made.insert(key, new);
        }
        state.steps.push(Rc::new(step));
        state.dynamics.push(dynamic);
        at(new)
    }

    fn dynamic_of(&self, step: usize) -> bool {
        self.state
            .borrow()
            .dynamics
            .get(step)
            .copied()
            .unwrap_or(true)
    }

    fn is_dynamic(&self, input: &FrameInput) -> bool {
        match &input.from {
            InputFrom::Literal { .. } => false,
            InputFrom::Ref { reference } => self.dynamic_of(reference.step),
            _ => true,
        }
    }

    /// A step's output as a compiled value of type `ty`.
    fn reference(&self, reference: FrameRef, ty: WgslType) -> CompiledFrameValue {
        let dynamic = self.dynamic_of(reference.step);
        CompiledFrameValue {
            input: FrameInput {
                ty,
                from: InputFrom::Ref { reference },
            },
            dynamic,
        }
    }

    /// Reads an input in a step of the loop its source is in, converted to `ty` if given.
    fn read(&self, input: FrameInput, ty: Option<WgslType>) -> FrameRef {
        let loop_id = match &input.from {
            InputFrom::Loop { loop_id, .. } => Some(loop_id.clone()),
            InputFrom::Ref { reference } => self
                .state
                .borrow()
                .steps
                .get(reference.step)
                .and_then(|s| s.loop_id.clone()),
            _ => None,
        };
        // The earlier plan's step reading the same value of the runtime keeps its number.
        if let (Some(reusing), InputFrom::Source { source }) = (&self.reusing, &input.from)
            && let Some(step) = reusing.runtime_read(source, input.ty, ty)
        {
            self.import(
                reusing,
                &CompiledFrameValue {
                    input: FrameInput {
                        ty: input.ty,
                        from: InputFrom::Ref {
                            reference: FrameRef {
                                step,
                                output: value_output(),
                                component: None,
                            },
                        },
                    },
                    dynamic: true,
                },
            );
            return FrameRef {
                step,
                output: value_output(),
                component: None,
            };
        }
        let key = match &input.from {
            InputFrom::Source { source }
                if loop_id.is_none()
                    && !matches!(source, FrameSource::Iteration(_) | FrameSource::PassSize) =>
            {
                Some((source.clone(), input.ty, ty))
            }
            _ => None,
        };
        if let Some(key) = &key
            && let Some(&step) = self.state.borrow().runtime_reads.get(key)
        {
            return FrameRef {
                step,
                output: value_output(),
                component: None,
            };
        }
        let reference = self.push(
            FrameStep::new(loop_id, StepKind::Read { input, ty }),
            true,
            "value",
        );
        if let Some(key) = key {
            self.state
                .borrow_mut()
                .runtime_reads
                .insert(key, reference.step);
        }
        reference
    }

    /// `value` as `ty`, through a step when it's not known now.
    fn cast(
        &self,
        value: Option<CompiledFrameValue>,
        ty: Option<WgslType>,
    ) -> Option<CompiledFrameValue> {
        let value = value?;
        let Some(ty) = ty else {
            return Some(value);
        };
        if value.input.ty == ty {
            return Some(value);
        }
        match &value.input.from {
            InputFrom::Literal { literal: v } => Some(literal(convert(v, value.input.ty, ty), ty)),
            _ => {
                let reference = self.read(value.input.clone(), Some(ty));
                Some(self.reference(reference, ty))
            }
        }
    }

    /// The type of an output of a node of an instance, unless it's a texture.
    fn output_type(
        &self,
        instance: &Instance<'g>,
        node: &GraphNode,
        handle: &str,
    ) -> Option<WgslType> {
        instance
            .types(node)
            .resolved_outputs
            .iter()
            .find(|o| o.id == handle)
            .filter(|o| !o.ty.is_resource())
            .map(|o| o.ty.value_type())
    }

    /// The innermost repeat zone around `zone` of an instance's document, else
    /// the one around the group node that document is the instance of, and so on up.
    fn enclosing_loop(&self, instance: &Rc<Instance<'g>>, zone: Option<&str>) -> Option<String> {
        let mut at = instance.clone();
        let mut current = zone.map(str::to_owned);
        loop {
            while let Some(id) = current.take() {
                let Some(found) = at.zones.zones.get(&id) else {
                    break;
                };
                if found.kind == ZoneKind::Repeat {
                    return Some(crate::passes::loop_id(&at.path, &id));
                }
                current = found.parent.clone();
            }
            let (_, group) = at.parent?;
            let outer = self.sources.parent(&at)?;
            current = outer
                .zones
                .node_zone
                .get(&outer.doc.nodes()[group as usize].id)
                .cloned();
            at = outer;
        }
    }

    /// The loop a node of an instance runs in, if it's in a repeat zone.
    fn loop_of(&self, instance: &Rc<Instance<'g>>, node: &str) -> Option<String> {
        let zone = instance.zones.node_zone.get(node).cloned();
        self.enclosing_loop(instance, zone.as_deref())
    }

    fn compile_output(
        &self,
        instance: &Rc<Instance<'g>>,
        index: usize,
        handle: &str,
    ) -> Option<CompiledFrameValue> {
        let node = &instance.doc.nodes()[index];
        let node_id = node.id.as_str();
        let own = self.output_type(instance, node, handle);
        match node.node_type.as_str() {
            "time" if handle == "frame" => Some(source(FrameSource::Frame, WgslType::I32)),
            "time" => Some(source(FrameSource::Time, WgslType::F32)),
            "delta" => Some(source(FrameSource::Delta, WgslType::F32)),
            "resolution" => Some(source(FrameSource::PassSize, WgslType::Vec2f)),
            BLOCK_TO_FRAME if instance.parent.is_none() => Some(source(
                FrameSource::Block(node_id.to_owned()),
                WgslType::F32,
            )),
            CURSOR => self.compile_cursor(handle),
            TOUCH => self.compile_touch(instance, index, handle),
            GAMEPAD => self.compile_gamepad(instance, index, handle),
            BODY_POINT => self.compile_body_point(instance, index, handle),
            FACE_EXPRESSION => self.compile_face_expression(instance, index, handle),
            BODY_POINTS => (handle == POINTS_COUNT)
                .then(|| literal(vec![points_set(&node.data).len() as f64], WgslType::U32)),
            BODY_TRACKING => None,
            BUFFER_LENGTH => {
                if !self.texture_size {
                    return None;
                }
                let Some(buffer) = self
                    .sources
                    .buffer_input(&instance.path, node_id, BUFFER_INPUT)
                else {
                    return Some(literal(vec![0.0], WgslType::U32));
                };
                let id = buffer.id().to_owned();
                self.state.borrow_mut().buffers.insert(id.clone(), buffer);
                let input = FrameInput::source(FrameSource::BufferLength(id), WgslType::U32);
                let reference = self.read(input, None);
                Some(self.reference(reference, WgslType::U32))
            }
            TEXTURE_SIZE => {
                if !self.texture_size {
                    return None;
                }
                let texture = self
                    .sources
                    .input(&instance.path, node_id, "texture")
                    .source();
                if texture != TextureSource::Empty {
                    self.state
                        .borrow_mut()
                        .sized
                        .insert(texture.id(), texture.clone());
                }
                let size =
                    FrameInput::source(FrameSource::TextureSize(texture.id()), WgslType::Vec3f);
                let level = self.input(instance, index, TEXTURE_SIZE_LEVEL)?;
                let loop_id = self.loop_of(instance, node_id);
                let reference = self.push(
                    FrameStep::new(
                        loop_id,
                        StepKind::Texel {
                            size,
                            level: Some(level.input),
                        },
                    ),
                    true,
                    handle,
                );
                Some(self.reference(reference, own.unwrap_or(WgslType::Vec2f)))
            }
            VIDEO => {
                if !is_video_metadata(handle) {
                    return None;
                }
                let asset = node
                    .data
                    .asset
                    .as_deref()
                    .and_then(|id| self.graph.project.assets.iter().find(|a| a.id() == id));
                if handle == VIDEO_INTERVAL {
                    return Some(literal(vec![frame_interval(asset)], WgslType::F32));
                }
                let duration = asset.and_then(|a| a.video()).map_or(0.0, |v| v.duration);
                Some(literal(vec![f64::from(duration as f32)], WgslType::F32))
            }
            GROUP_INPUT => {
                let (_, group) = instance.parent?;
                let parent = self.sources.parent(instance)?;
                let value = self.input(&parent, group as usize, handle);
                self.cast(value, own)
            }
            NODE_GROUP => {
                let definition = self.graph.project.document(node.definition_ref()?)?;
                let out = definition.output_node_of(handle)?;
                let child = self.sources.child(instance, node_id)?;
                let out = child
                    .doc
                    .index_of(out)
                    .or_else(|| child.doc.node_index(&out.id))?;
                let value = self.input(&child, out, handle);
                self.cast(value, own)
            }
            REROUTE => {
                let value = self.input(instance, index, "in");
                self.cast(value, own)
            }
            PASS_REPEAT_INPUT if handle == ITERATION_HANDLE => {
                let zone = instance.zones.zone_of_boundary.get(node_id)?;
                let loop_id = SimulationRef {
                    path: instance.path.clone(),
                    zone: zone.clone(),
                }
                .id();
                debug_assert_eq!(
                    iteration_source(&loop_id),
                    FrameSource::Iteration(loop_id.clone()).to_string()
                );
                Some(source(FrameSource::Iteration(loop_id), WgslType::I32))
            }
            ty => match zone_kind_of(ty) {
                Some(ZoneKind::Repeat) => self.compile_zone_value(instance, node_id, handle),
                Some(ZoneKind::Simulation | ZoneKind::Passes | ZoneKind::Compute) => None,
                None => self.compile_node(instance, index, handle),
            },
        }
    }

    /// An output of a Cursor: read from the live values, as many as it takes.
    fn compile_cursor(&self, handle: &str) -> Option<CompiledFrameValue> {
        let live = |name: &str| source(FrameSource::Live(name.to_owned()), WgslType::F32);
        let pair = |x: &str, y: &str| {
            self.kernel_step(
                Kernel::Declare,
                [("x", live(x), WgslType::F32), ("y", live(y), WgslType::F32)],
                ("value", WgslType::Vec2f),
            )
        };
        match handle {
            "position" => Some(pair(live_names::CURSOR_X, live_names::CURSOR_Y)),
            "wheel" => Some(pair(live_names::CURSOR_WHEEL_X, live_names::CURSOR_WHEEL_Y)),
            "pixel" => Some(self.texel_of(pair(live_names::CURSOR_X, live_names::CURSOR_Y))),
            "inside" => self.cast(Some(live(live_names::CURSOR_INSIDE)), Some(WgslType::Bool)),
            _ => {
                let name = cursor_button_name(handle)?;
                self.cast(Some(live(&name)), Some(WgslType::Bool))
            }
        }
    }

    /// The device a Touch or Gamepad reads: its `index` input as the node stores it, since the
    /// input is compiled in and picks which live names the plan reads. A link into it is ignored.
    fn device_index(&self, instance: &Rc<Instance<'g>>, node: usize, count: usize) -> usize {
        let node = &instance.doc.nodes()[node];
        let descriptor = instance.descriptor(node);
        let stored = node
            .data
            .values
            .get(DEVICE_INDEX)
            .or_else(|| descriptor.default_value(DEVICE_INDEX));
        let value = stored_value(stored, WgslType::I32)
            .first()
            .copied()
            .unwrap_or(0.0);
        (value.max(0.0) as usize).min(count - 1)
    }

    /// An output of a Touch: the finger its `index` picks, read from the live values.
    fn compile_touch(
        &self,
        instance: &Rc<Instance<'g>>,
        node: usize,
        handle: &str,
    ) -> Option<CompiledFrameValue> {
        let finger = self.device_index(instance, node, live_names::TOUCH_FINGERS);
        let live = |name: &str| source(FrameSource::Live(name.to_owned()), WgslType::F32);
        let channel = |name: &str| live(&live_names::touch(finger, name));
        let position = || {
            self.kernel_step(
                Kernel::Declare,
                [
                    ("x", channel("x"), WgslType::F32),
                    ("y", channel("y"), WgslType::F32),
                ],
                ("value", WgslType::Vec2f),
            )
        };
        match handle {
            "position" => Some(position()),
            "pixel" => Some(self.texel_of(position())),
            "down" | "pressed" => self.cast(Some(channel(handle)), Some(WgslType::Bool)),
            "pressure" => Some(channel("pressure")),
            "id" => self.cast(Some(channel("id")), Some(WgslType::I32)),
            "count" => self.cast(Some(live(live_names::TOUCH_COUNT)), Some(WgslType::I32)),
            _ => None,
        }
    }

    /// An output of a Gamepad: the one its `index` picks, read from the live values.
    fn compile_gamepad(
        &self,
        instance: &Rc<Instance<'g>>,
        node: usize,
        handle: &str,
    ) -> Option<CompiledFrameValue> {
        let pad = self.device_index(instance, node, live_names::GAMEPADS);
        let channel = |name: &str| {
            source(
                FrameSource::Live(live_names::gamepad(pad, name)),
                WgslType::F32,
            )
        };
        let pair = |x: &str, y: &str| {
            self.kernel_step(
                Kernel::Declare,
                [
                    ("x", channel(x), WgslType::F32),
                    ("y", channel(y), WgslType::F32),
                ],
                ("value", WgslType::Vec2f),
            )
        };
        // The pad gives a stick as it reads, and the node's dead zone shapes it.
        let stick = |side: &str| {
            let raw = pair(&format!("{side}.x"), &format!("{side}.y"));
            let zone = self.input(instance, node, DEAD_ZONE)?;
            Some(self.kernel_step(
                Kernel::DeadZone,
                [
                    ("stick", raw, WgslType::Vec2f),
                    ("zone", zone, WgslType::F32),
                ],
                ("result", WgslType::Vec2f),
            ))
        };
        match handle {
            "connected" => self.cast(Some(channel("connected")), Some(WgslType::Bool)),
            "left_stick" => stick("left"),
            "right_stick" => stick("right"),
            "left_trigger" => Some(channel("trigger.left")),
            "right_trigger" => Some(channel("trigger.right")),
            "dpad" => Some(pair("dpad.x", "dpad.y")),
            _ => {
                let name = gamepad_button_name(pad, handle)?;
                self.cast(
                    Some(source(FrameSource::Live(name), WgslType::F32)),
                    Some(WgslType::Bool),
                )
            }
        }
    }

    /// The integer a node stores for a compiled-in input `input`, within `0..count`: it picks which
    /// live names the plan reads, so a link into it is ignored.
    fn stored_index(
        &self,
        instance: &Rc<Instance<'g>>,
        node: usize,
        input: &str,
        count: usize,
    ) -> usize {
        let node = &instance.doc.nodes()[node];
        let descriptor = instance.descriptor(node);
        let stored = node
            .data
            .values
            .get(input)
            .or_else(|| descriptor.default_value(input));
        let value = stored_value(stored, WgslType::I32)
            .first()
            .copied()
            .unwrap_or(0.0);
        (value.max(0.0) as usize).min(count - 1)
    }

    /// The tracker a reading node's `tracking` link leads to and the person it follows, or `None`
    /// when it leads to none, or to one with no picture to read.
    fn tracker_of(&self, instance: &Rc<Instance<'g>>, node: usize) -> Option<(String, usize)> {
        let id = &instance.doc.nodes()[node].id;
        let found = self.sources.tracker_input(&instance.path, id, TRACKING)?;
        let tracker = self.sources.tracker(&found).ok()?;
        let person = self.stored_index(instance, node, PERSON, MAX_PEOPLE);
        Some((tracker.id, person))
    }

    /// An output of a Body Point: the numbers of its point, read from the live values. A point
    /// of no tracker rests where an unmeasured one does.
    fn compile_body_point(
        &self,
        instance: &Rc<Instance<'g>>,
        node: usize,
        handle: &str,
    ) -> Option<CompiledFrameValue> {
        let data = &instance.doc.nodes()[node].data;
        let choice = point_choice(data)?;
        let place = |tracker: &str, person: usize| {
            match choice {
                PointChoice::At(set, point) => Some((set, point)),
                PointChoice::FaceByNumber => Some((
                    Set::Face,
                    self.stored_index(instance, node, POINT_NUMBER, FACE_POINTS),
                )),
            }
            .map(|(set, point)| (tracker.to_owned(), person, set, point))
        };
        let found = self
            .tracker_of(instance, node)
            .and_then(|(tracker, person)| place(&tracker, person));
        let channel = |name: &str| match &found {
            Some((tracker, person, set, point)) => source(
                FrameSource::Live(tracking::name(tracker, *person, *set, *point, name)),
                WgslType::F32,
            ),
            None => literal(
                vec![live_names::default_of(&format!(
                    "track.x.0.body.nose.{name}"
                ))],
                WgslType::F32,
            ),
        };
        match handle {
            POINT_POSITION => Some(self.kernel_step(
                Kernel::Declare,
                [
                    ("x", channel("x"), WgslType::F32),
                    ("y", channel("y"), WgslType::F32),
                ],
                ("value", WgslType::Vec2f),
            )),
            POINT_DEPTH => Some(channel("depth")),
            POINT_METRES => Some(self.kernel_step(
                Kernel::Declare,
                [
                    ("x", channel("metres.x"), WgslType::F32),
                    ("y", channel("metres.y"), WgslType::F32),
                    ("z", channel("metres.z"), WgslType::F32),
                ],
                ("value", WgslType::Vec3f),
            )),
            POINT_CONFIDENCE => Some(channel("confidence")),
            POINT_SEEN => self.cast(Some(channel("seen")), Some(WgslType::Bool)),
            _ => None,
        }
    }

    /// The output of a Face Expression: how far the face makes the expression.
    fn compile_face_expression(
        &self,
        instance: &Rc<Instance<'g>>,
        node: usize,
        handle: &str,
    ) -> Option<CompiledFrameValue> {
        if handle != "amount" {
            return None;
        }
        let expression = expression_index(&instance.doc.nodes()[node].data);
        match self.tracker_of(instance, node) {
            Some((tracker, person)) => Some(source(
                FrameSource::Live(tracking::expression_name(&tracker, person, expression)),
                WgslType::F32,
            )),
            None => Some(literal(vec![0.0], WgslType::F32)),
        }
    }

    /// The whole texels of the canvas a UV position falls on, as the rest of the project counts
    /// them: rows go down.
    fn texel_of(&self, position: CompiledFrameValue) -> CompiledFrameValue {
        let canvas = source(FrameSource::Canvas, WgslType::Vec2f);
        self.kernel_step(
            Kernel::UvToTexel,
            [
                ("uv", position, WgslType::Vec2f),
                ("size", canvas, WgslType::Vec2f),
            ],
            ("result", WgslType::Vec2i),
        )
    }

    /// A step that applies `kernel` to `inputs`, as a node of its own would, and its output.
    fn kernel_step<const N: usize>(
        &self,
        kernel: Kernel,
        inputs: [(&str, CompiledFrameValue, WgslType); N],
        (output, output_type): (&str, WgslType),
    ) -> CompiledFrameValue {
        let ids: Vec<NodeInputDef> = inputs
            .iter()
            .map(|(id, _, ty)| NodeInputDef::new(*id, *id, &[*ty]))
            .collect();
        let input_types = inputs.iter().map(|(id, _, ty)| ((*id).to_owned(), *ty));
        let present = inputs.iter().map(|(id, _, _)| (*id).to_owned());
        let step = NodeStep {
            node_type: CURSOR.to_owned(),
            cpu: CpuHandle(kernel_cpu(Arc::new(move |_: &NodeData| kernel))),
            kernel: KernelHandle(Some(kernel)),
            data: Rc::new(NodeData::default()),
            input_types: Rc::new(input_types.collect()),
            output_types: Rc::new(BTreeMap::from([(output.to_owned(), output_type)])),
            output_type,
            resolved_inputs: Rc::new(ids),
            present: present.collect(),
            inputs: inputs
                .into_iter()
                .map(|(id, value, _)| (id.to_owned(), value.input))
                .collect(),
            operands: BTreeMap::new(),
            params: BTreeMap::new(),
        };
        let reference = self.push(
            FrameStep::new(None, StepKind::Node(Box::new(step))),
            true,
            output,
        );
        self.reference(reference, output_type)
    }

    /// What a node's input reads: its link's value, or its stored one. A link
    /// the analysis refuses gives the stored value.
    fn input(
        &self,
        instance: &Rc<Instance<'g>>,
        node: usize,
        input_id: &str,
    ) -> Option<CompiledFrameValue> {
        instance.doc.nodes().get(node)?;
        let edge = instance
            .feeds_at(node)
            .find(|(e, _)| e.target_handle == input_id);
        match edge {
            Some((edge, source)) if !self.analysis.is_refused_at(instance, edge, source, node) => {
                self.compile_at(instance, source?, &edge.source_handle)
            }
            _ => self.unlinked(instance, node, input_id),
        }
    }

    /// Whether an instance's unlinked inputs are uniforms.
    fn scoped(&self, instance: &Instance<'g>) -> bool {
        if let Some(&known) = self.state.borrow().scoped.get(&instance.id) {
            return known;
        }
        let definition = match instance.parent {
            None => Some(ROOT_ID),
            Some(_) => self.sources.parent(instance).and_then(|parent| {
                let (_, group) = instance.parent?;
                parent.doc.nodes()[group as usize].definition_ref()
            }),
        };
        let scoped = definition.is_some_and(|d| self.uniform_scopes.iter().any(|s| s == d));
        self.state.borrow_mut().scoped.insert(instance.id, scoped);
        scoped
    }

    /// An unlinked input's value: a uniform where inputs are, else a literal.
    fn unlinked(
        &self,
        instance: &Instance<'g>,
        node: usize,
        input_id: &str,
    ) -> Option<CompiledFrameValue> {
        let node = instance.doc.nodes().get(node)?;
        let descriptor = instance.descriptor(node);
        let types = instance.types(node);
        let ty = types.input_type(input_id).filter(|t| !t.is_resource())?;
        let stored = node
            .data
            .values
            .get(input_id)
            .or_else(|| descriptor.default_value(input_id));
        if self.scoped(instance) {
            let def = descriptor.inputs.iter().find(|i| i.id == input_id);
            if def.is_none_or(|d| input_control(d, ty).is_uniform()) {
                let input = UniformInput {
                    node: node.id.as_str().into(),
                    input: input_id.into(),
                    ty,
                    fallback: descriptor.default_value(input_id).cloned(),
                };
                let name = self.register_uniform(input, uniform_value(ty, stored));
                // Uniforms are floats, converted to the input's type.
                return Some(source(
                    FrameSource::Uniform(name),
                    make_type(ScalarKind::F32, ty.components()),
                ));
            }
        }
        Some(literal(stored_value(stored, ty), ty))
    }

    /// A node's param: a uniform where inputs are, else a literal.
    fn param(&self, instance: &Instance<'g>, node_id: &str, param: &NodeParam) -> FrameInput {
        let ty = make_type(ScalarKind::F32, param.value.len());
        if self.scoped(instance) {
            let input = UniformInput {
                node: node_id.into(),
                input: param.key.as_str().into(),
                ty,
                fallback: None,
            };
            let value = uniform_value(ty, Some(&param_value(&param.value)));
            let name = self.register_uniform(input, value);
            return FrameInput::source(FrameSource::Uniform(name), ty);
        }
        FrameInput::literal(param.value.clone(), ty)
    }

    /// Records a uniform the program reads, by its name, and returns the name.
    /// Its value is replaced when the same input is read again.
    fn register_uniform(&self, input: UniformInput, value: UniformValue) -> UniformId {
        let name = self.names.intern(&uniform_name(&input.node, &input.input));
        let mut state = self.state.borrow_mut();
        // A name read again keeps its place and takes the new value.
        match state.uniforms.get_mut(&name) {
            Some(known) => *known = value,
            None => {
                state.uniforms.insert(name, value);
            }
        }
        match state.uniform_inputs.get_mut(&name) {
            Some(known) => *known = input,
            None => {
                state.uniform_inputs.insert(name, input);
            }
        }
        name
    }

    fn step_shape(&self, types: &Rc<ResolvedNodeTypes>) -> StepShape {
        let key = Rc::as_ptr(types) as usize;
        if let Some((_, shape)) = self.state.borrow().shapes.get(&key) {
            return shape.clone();
        }
        let input_types = if types.input_types.values().any(|t| t.is_resource()) {
            types
                .input_types
                .iter()
                .filter(|(_, t)| !t.is_resource())
                .map(|(id, t)| (id.clone(), t.value_type()))
                .collect()
        } else {
            types.input_types.clone()
        };
        let shape = StepShape {
            input_types: Rc::new(input_types),
            output_types: Rc::new(
                types
                    .resolved_outputs
                    .iter()
                    .map(|o| (o.id.clone(), o.ty.value_type()))
                    .collect(),
            ),
            resolved_inputs: Rc::new(types.resolved_inputs.clone()),
        };
        self.state
            .borrow_mut()
            .shapes
            .insert(key, (types.clone(), shape.clone()));
        shape
    }

    fn step_data(&self, node: &'g GraphNode) -> Rc<NodeData> {
        let key = std::ptr::from_ref(node) as usize;
        self.state
            .borrow_mut()
            .data
            .entry(key)
            .or_insert_with(|| {
                // A step is kept through an edit to the node's label, so it holds none.
                Rc::new(NodeData {
                    label: None,
                    ..node.data.clone()
                })
            })
            .clone()
    }

    fn compile_node(
        &self,
        instance: &Rc<Instance<'g>>,
        index: usize,
        handle: &str,
    ) -> Option<CompiledFrameValue> {
        let node = &instance.doc.nodes()[index];
        let descriptor = instance.descriptor(node);
        let cpu = descriptor.cpu.clone()?;
        let types = instance.types(node);
        let mut inputs = BTreeMap::new();
        let mut operands = BTreeMap::new();
        let only = match self.analysis.read_by(instance, node) {
            Read::All => None,
            Read::Only(ids) => Some(ids),
        };
        let read: Vec<&str> = match &only {
            None => types
                .resolved_inputs
                .iter()
                .map(|i| i.id.as_str())
                .collect(),
            Some(ids) => ids.iter().map(String::as_str).collect(),
        };
        for id in read {
            let variadic = types
                .resolved_inputs
                .iter()
                .find(|i| i.id == id)
                .is_some_and(|d| d.variadic);
            if variadic {
                let values: Vec<Option<CompiledFrameValue>> = instance
                    .feeds_at(index)
                    .filter(|(e, _)| e.target_handle == id)
                    .map(|(e, source)| self.compile_at(instance, source?, &e.source_handle))
                    .collect();
                let values: Vec<CompiledFrameValue> = values.into_iter().collect::<Option<_>>()?;
                operands.insert(id.to_owned(), values.into_iter().map(|v| v.input).collect());
            } else {
                let value = self.input(instance, index, id)?;
                inputs.insert(id.to_owned(), value.input);
            }
        }
        let params = descriptor
            .params
            .iter()
            .map(|p| (p.key.clone(), self.param(instance, &node.id, p)))
            .collect::<BTreeMap<_, _>>();
        let shape = self.step_shape(&types);
        let data = self.step_data(node);
        let step = NodeStep {
            node_type: node.node_type.clone(),
            cpu: CpuHandle(cpu),
            kernel: KernelHandle(descriptor.kernel.as_ref().map(|k| k(&node.data))),
            data,
            params,
            input_types: shape.input_types.clone(),
            output_types: shape.output_types.clone(),
            output_type: types.output_type.value_type(),
            resolved_inputs: shape.resolved_inputs.clone(),
            inputs,
            operands,
            present: given_inputs(&self.sources.place(instance), node),
        };
        let dynamic = step
            .inputs
            .values()
            .chain(step.operands.values().flatten())
            .chain(step.params.values())
            .any(|i| self.is_dynamic(i));
        if !dynamic {
            let output_types = step.output_types.clone();
            #[allow(clippy::redundant_clone)]
            let type_of = |id: &str| output_types.get(id).copied().unwrap_or(WgslType::F32);
            // Only literals: nothing the runtime or a loop knows is read, so it's known now.
            let folded = fold_step(&step);
            let mut state = self.state.borrow_mut();
            for (id, value) in &folded {
                state.memo.insert(
                    instance.id,
                    index,
                    id,
                    Some(literal(value.clone(), type_of(id))),
                );
            }
            drop(state);
            return Some(literal(
                folded.get(handle).cloned().unwrap_or_else(|| vec![0.0]),
                type_of(handle),
            ));
        }
        let ty = step
            .output_types
            .get(handle)
            .copied()
            .unwrap_or(WgslType::F32);
        let loop_id = self.loop_of(instance, &node.id);
        let reference = self.push(
            FrameStep::new(loop_id, StepKind::Node(Box::new(step))),
            true,
            handle,
        );
        Some(self.reference(reference, ty))
    }

    /// An output of a repeat zone's boundary: an item's current value, or its final one.
    fn compile_zone_value(
        &self,
        instance: &Rc<Instance<'g>>,
        node_id: &str,
        handle: &str,
    ) -> Option<CompiledFrameValue> {
        let zone_id = instance.zones.zone_of_boundary.get(node_id)?;
        let zone = instance.zones.zones.get(zone_id)?;
        let start = instance.doc.node(&zone.input_id)?;
        let start_index = instance.doc.index_of(start)?;
        let loop_id = crate::passes::loop_id(&instance.path, &zone.id);
        let output = instance.doc.node(&zone.output_id);
        let outputs = output.map_or_else(Vec::new, |o| instance.types(o).resolved_outputs.clone());
        let item_type = |id: &str| {
            outputs
                .iter()
                .find(|o| o.id == id)
                .filter(|o| !o.ty.is_resource())
                .map(|o| o.ty.value_type())
        };
        if instance.doc.node(node_id)?.is(REPEAT_INPUT) {
            let ty = if handle == ITERATION_HANDLE {
                WgslType::I32
            } else {
                item_type(handle)?
            };
            return Some(CompiledFrameValue {
                input: FrameInput {
                    ty,
                    from: InputFrom::Loop {
                        loop_id,
                        item: handle.to_owned(),
                    },
                },
                dynamic: true,
            });
        }
        let known = self.state.borrow().zones.get(&loop_id).copied();
        let index = match known {
            Some(index) => index,
            None => {
                let output_index = output
                    .and_then(|o| instance.doc.index_of(o))
                    .unwrap_or(usize::MAX);
                let iterations = self.input(instance, start_index, ITERATIONS_HANDLE);
                let mut items = Vec::new();
                for item in zone_items(output) {
                    let initial = self.input(instance, start_index, &item.id);
                    let next = self.input(instance, output_index, &item.id);
                    let ty = item_type(&item.id);
                    let (Some(initial), Some(next), Some(ty)) = (initial, next, ty) else {
                        return None;
                    };
                    items.push(RepeatItem {
                        id: item.id,
                        ty,
                        initial: initial.input,
                        next: next.input,
                    });
                }
                let iterations = iterations?;
                let parent = self.enclosing_loop(instance, zone.parent.as_deref());
                let step = RepeatStep {
                    id: loop_id.clone(),
                    iterations: iterations.input,
                    max: zone_max_iterations(start),
                    items,
                };
                let index = self
                    .push(FrameStep::new(parent, StepKind::Repeat(step)), true, handle)
                    .step;
                self.state.borrow_mut().zones.insert(loop_id, index);
                index
            }
        };
        let ty = item_type(handle)?;
        Some(self.reference(
            FrameRef {
                step: index,
                output: output_name(handle),
                component: None,
            },
            ty,
        ))
    }
}

/// A node step computed alone, with no dynamic inputs, by its CPU code. Its
/// inputs are literals, and a reference to a step reads as zero: such a step
/// is not in the program it's folded in.
fn fold_step(step: &NodeStep) -> BTreeMap<String, Value> {
    let params: BTreeMap<String, Vec<f64>> = step
        .params
        .iter()
        .map(|(key, input)| (key.clone(), literal_as(input, WgslType::F32)))
        .collect();
    (step.cpu.0)(&CpuCtx {
        inputs: &LiteralInputs { step },
        input_types: &step.input_types,
        output_types: &step.output_types,
        output_type: step.output_type,
        resolved_inputs: &step.resolved_inputs,
        data: &step.data,
        params: &params,
    })
}

/// The inputs of a folded step, as its CPU code reads them.
struct LiteralInputs<'s> {
    step: &'s NodeStep,
}

impl CpuInputs for LiteralInputs<'_> {
    fn input(&self, id: &str) -> Value {
        let ty = self
            .step
            .input_types
            .get(id)
            .copied()
            .unwrap_or(WgslType::F32);
        self.step
            .inputs
            .get(id)
            .map_or_else(|| vec![0.0], |i| literal_as(i, ty))
    }

    fn operands(&self, id: &str) -> Vec<Value> {
        let ty = self
            .step
            .input_types
            .get(id)
            .copied()
            .unwrap_or(WgslType::F32);
        self.step
            .operands
            .get(id)
            .map(|list| list.iter().map(|i| literal_as(i, ty)).collect())
            .unwrap_or_default()
    }

    fn is_present(&self, id: &str) -> bool {
        self.step.present.iter().any(|p| p == id)
    }
}

fn literal_as(input: &FrameInput, ty: WgslType) -> Value {
    let value = match &input.from {
        InputFrom::Literal { literal } => literal.clone(),
        _ => vec![0.0],
    };
    convert(&value, input.ty, ty)
}

impl FrameSizing for FrameCompiler<'_> {
    fn input_arg(
        &self,
        path: &[String],
        node: &str,
        input: &str,
        component: usize,
    ) -> Option<FrameArg> {
        FrameCompiler::input_arg(self, path, node, input, component)
    }

    fn input_value_arg(&self, path: &[String], node: &str, input: &str) -> Option<FrameArg> {
        FrameCompiler::input_value_arg(self, path, node, input)
    }
}

/// The frame values a texture's size (or a video's time) reads.
pub(super) fn texture_refs(texture: &TextureSource) -> Vec<&FrameRef> {
    let size = match texture {
        TextureSource::Render { size, .. }
        | TextureSource::State { size, .. }
        | TextureSource::Compute { size, .. } => Some(size),
        TextureSource::Loop(source) => Some(&source.size),
        TextureSource::Media { .. } | TextureSource::Array { .. } | TextureSource::Empty => None,
    };
    let mut args: Vec<&FrameArg> = Vec::new();
    match size {
        Some(crate::passes::TextureSize::Pixels { width, height }) => args.extend([width, height]),
        Some(crate::passes::TextureSize::Scale { scale, .. }) => args.push(scale),
        None => {}
    }
    if let TextureSource::Media {
        time: Some(time), ..
    } = texture
    {
        args.push(time);
    }
    args.into_iter()
        .filter_map(|arg| match arg {
            FrameArg::Frame(reference) => Some(reference),
            FrameArg::Literal(_) => None,
        })
        .collect()
}

/// The WGSL identifier of a hoisted frame value's field.
pub fn frame_value_field(node_id: &str, handle: &str) -> String {
    format!("f_{}_{}", ident_suffix(node_id), ident_suffix(handle))
}
