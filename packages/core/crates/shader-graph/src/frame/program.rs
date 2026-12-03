use rustc_hash::{FxHashMap, FxHashSet};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::iter;
use std::rc::Rc;
use std::sync::Arc;

use indexmap::IndexMap;

/// An `IndexMap` with the fast hasher: its keys are ours, not an attacker's.
type FxIndexMap<K, V> = IndexMap<K, V, rustc_hash::FxBuildHasher>;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use super::analysis::{FrameValueAnalysis, Read};
use super::reuse::{FrameReuse, Kept, Reusing};
use super::upstream::visit_upstream;
use crate::assets::frame_interval;
use crate::codegen::{
    CodegenGraph, UniformInput, UniformValue, ident_suffix, param_value, uniform_name,
    uniform_value,
};
use crate::graph::{GROUP_INPUT, GraphNode, NODE_GROUP, REROUTE, ROOT_ID};
use crate::nodes::cpu::{Kernel, convert, stored_value};
use crate::nodes::{
    TEXTURE_SIZE, TEXTURE_SIZE_LEVEL, VIDEO, VIDEO_INTERVAL, is_video_metadata, registered,
};
use crate::passes::{
    FrameArg, FrameSizing, Instance, OutputTable, SimulationRef, Size, TextureSource,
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

/// Where a frame program reads what only the runtime knows.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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
    /// An input value that's a uniform, so editing it doesn't recompile.
    Uniform(String),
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
            Self::Uniform(name) => write!(f, "uniform:{name}"),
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
                } else {
                    Self::Uniform(text.strip_prefix("uniform:")?.to_owned())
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

/// An output of a step of a frame program, or one component of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameRef {
    pub step: usize,
    pub output: String,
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameStep {
    /// The repeat step whose body it's in, which runs it instead of the program.
    #[serde(rename = "loop", skip_serializing_if = "Option::is_none")]
    pub loop_id: Option<String>,
    #[serde(flatten)]
    pub kind: StepKind,
}

/// The frame values a plan needs, as steps each reading only earlier ones
/// (or the body of the loop they're in).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FrameProgram {
    /// Shared with the programs of later plans that reuse them.
    pub steps: Vec<Rc<FrameStep>>,
}

impl FrameProgram {
    pub fn new(steps: Vec<FrameStep>) -> Self {
        Self {
            steps: steps.into_iter().map(Rc::new).collect(),
        }
    }

    /// Every input the program reads, in step order.
    pub fn inputs(&self) -> impl Iterator<Item = &FrameInput> {
        self.steps.iter().flat_map(|step| step_inputs(step))
    }

    /// Gives each node step its CPU evaluator again, which the JSON form
    /// doesn't carry: a program read back by type name gets the registry's.
    pub fn restore_evaluators(&mut self) -> Result<(), RestoreError> {
        for step in &mut self.steps {
            if let StepKind::Node(node) = &mut Rc::make_mut(step).kind {
                let no_evaluator = || RestoreError::NoEvaluator(node.node_type.clone());
                let descriptor = registered(&node.node_type).ok_or_else(no_evaluator)?;
                let cpu = descriptor.cpu.clone().ok_or_else(no_evaluator)?;
                node.cpu = CpuHandle(cpu);
                node.kernel = KernelHandle(descriptor.kernel.as_ref().map(|k| k(&node.data)));
            }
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
}

pub type IterationOf<'a> = dyn Fn(&str) -> Option<f64> + 'a;
pub type TextureSizeOf<'a> = dyn Fn(&str) -> Option<(Size, Option<u32>)> + 'a;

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
    /// The values of uniform inputs, by name.
    pub uniforms: &'a [(String, UniformValue)],
}

/// The steps a step reads.
pub fn step_inputs(step: &FrameStep) -> Vec<&FrameInput> {
    match &step.kind {
        StepKind::Node(node) => node
            .inputs
            .values()
            .chain(node.operands.values().flatten())
            .chain(node.params.values())
            .collect(),
        StepKind::Read { input, .. } => vec![input],
        StepKind::Texel { size, level } => iter::once(size).chain(level.iter()).collect(),
        StepKind::Repeat(repeat) => iter::once(&repeat.iterations)
            .chain(repeat.items.iter().flat_map(|i| [&i.initial, &i.next]))
            .collect(),
    }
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
                _ => {}
            }
        }
    }
    found
}

fn source_value(source: &FrameSource, env: &FrameEnv<'_>) -> Value {
    match source {
        FrameSource::Time => vec![env.time],
        FrameSource::Delta => vec![env.delta],
        FrameSource::Frame => vec![env.frame],
        FrameSource::Canvas => vec![f64::from(env.canvas.width), f64::from(env.canvas.height)],
        FrameSource::PassSize => vec![
            f64::from(env.pass_size.width),
            f64::from(env.pass_size.height),
        ],
        FrameSource::Iteration(id) => vec![env.iteration.and_then(|f| f(id)).unwrap_or(0.0)],
        FrameSource::TextureSize(id) => {
            let (size, levels) = env
                .texture_size
                .and_then(|f| f(id))
                .unwrap_or((Size::new(1, 1), None));
            vec![
                f64::from(size.width),
                f64::from(size.height),
                f64::from(levels.unwrap_or(1)),
            ]
        }
        FrameSource::Uniform(name) => env.uniforms.iter().find(|(n, _)| n == name).map_or_else(
            || vec![0.0],
            |(_, v)| v.0.iter().map(|c| f64::from(*c)).collect(),
        ),
    }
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

type Outputs = BTreeMap<String, Value>;

struct LoopState {
    iteration: usize,
    state: BTreeMap<String, Value>,
}

#[derive(Default)]
struct RunState {
    /// Each step's outputs once computed, forgotten between a repeat's iterations.
    memo: Vec<Option<Outputs>>,
    /// Steps on the work stack: a read of one of them is a cycle, which reads as zero.
    computing: Vec<bool>,
    loops: FxHashMap<String, LoopState>,
    /// Set while an attempt runs: `Some(None)` until it reads a step not
    /// computed yet, then that step.
    probe: Option<Option<usize>>,
}

enum Attempt {
    Done(Outputs),
    Missing(usize),
}

/// The values of a frame program, computed when first asked for and kept:
/// what isn't asked for isn't computed, nor is what only it reads (a texture's
/// size, say, which the runtime may not know yet). A step is computed by an
/// attempt that reads its inputs; an input not computed yet ends the attempt,
/// and that step is computed next, on an explicit stack.
pub struct FrameValues<'a, 'e> {
    program: &'a FrameProgram,
    bodies: Cow<'a, LoopBodies>,
    env: FrameEnv<'e>,
    state: RefCell<RunState>,
    /// Outputs computed before for the same frame, which this reads as its own.
    known: Option<&'a [Option<Outputs>]>,
}

impl<'a, 'e> FrameValues<'a, 'e> {
    pub fn new(program: &'a FrameProgram, env: FrameEnv<'e>) -> Self {
        Self::with_bodies(program, Cow::Owned(loop_bodies(program)), env)
    }

    /// `new` with the program's `loop_bodies` already found.
    pub fn with_bodies(
        program: &'a FrameProgram,
        bodies: Cow<'a, LoopBodies>,
        env: FrameEnv<'e>,
    ) -> Self {
        let count = program.steps.len();
        Self {
            program,
            bodies,
            env,
            state: RefCell::new(RunState {
                memo: vec![None; count],
                computing: vec![false; count],
                loops: FxHashMap::default(),
                probe: None,
            }),
            known: None,
        }
    }

    /// `with_bodies`, reading the outputs of `cache` (from an evaluation of
    /// the same frame) as computed.
    pub fn with_cache(
        program: &'a FrameProgram,
        bodies: &'a LoopBodies,
        env: FrameEnv<'e>,
        cache: &'a FrameCache,
    ) -> Self {
        Self {
            known: Some(&cache.outputs),
            ..Self::with_bodies(program, Cow::Borrowed(bodies), env)
        }
    }

    fn into_memo(self) -> Vec<Option<Outputs>> {
        self.state.into_inner().memo
    }

    fn outputs_of<R>(&self, step: usize, f: impl FnOnce(Option<&Outputs>) -> R) -> R {
        let state = self.state.borrow();
        let own = state.memo.get(step).and_then(Option::as_ref);
        f(own.or_else(|| self.known.and_then(|k| k.get(step)?.as_ref())))
    }

    /// The value of a step's output.
    pub fn value(&self, reference: &FrameRef) -> Value {
        let value = self.output_value(reference.step, &reference.output);
        match reference.component {
            None => value,
            Some(c) => vec![value.get(c).copied().unwrap_or(0.0)],
        }
    }

    /// A number of the program: a literal, or one component of a step's output.
    pub fn arg(&self, arg: &FrameArg) -> f64 {
        match arg {
            FrameArg::Literal(n) => *n,
            FrameArg::Frame(reference) => self.value(reference).first().copied().unwrap_or(0.0),
        }
    }

    /// All the outputs of a step, by handle.
    pub fn step_outputs(&self, step: usize) -> Outputs {
        self.ensure(step);
        self.outputs_of(step, |o| o.cloned().unwrap_or_default())
    }

    fn memoised(&self, step: usize) -> bool {
        self.outputs_of(step, |o| o.is_some())
    }

    fn memo_output(&self, step: usize, output: &str) -> Option<Value> {
        self.outputs_of(step, |o| {
            o.map(|outputs| outputs.get(output).cloned().unwrap_or_else(|| vec![0.0]))
        })
    }

    fn output_value(&self, step: usize, output: &str) -> Value {
        if let Some(value) = self.memo_output(step, output) {
            return value;
        }
        let computing = self.state.borrow().computing.get(step).copied();
        if step >= self.program.steps.len() || computing != Some(false) {
            return vec![0.0];
        }
        if let Some(probe) = self.state.borrow_mut().probe.as_mut() {
            probe.get_or_insert(step);
            return vec![0.0];
        }
        self.ensure(step);
        self.memo_output(step, output).unwrap_or_else(|| vec![0.0])
    }

    /// Computes `root` and everything its computation reads, on an explicit stack.
    fn ensure(&self, root: usize) {
        let computing = self.state.borrow().computing.get(root).copied();
        if computing != Some(false) || self.memoised(root) {
            return;
        }
        self.state.borrow_mut().computing[root] = true;
        let mut stack = vec![root];
        while let Some(&top) = stack.last() {
            match self.attempt(top) {
                Attempt::Done(outputs) => {
                    let mut state = self.state.borrow_mut();
                    state.memo[top] = Some(outputs);
                    state.computing[top] = false;
                    stack.pop();
                }
                Attempt::Missing(dep) => {
                    self.state.borrow_mut().computing[dep] = true;
                    stack.push(dep);
                }
            }
        }
    }

    fn attempt(&self, step: usize) -> Attempt {
        let outer = self.state.borrow_mut().probe.replace(None);
        let outputs = self.compute(step);
        let missing = std::mem::replace(&mut self.state.borrow_mut().probe, outer).flatten();
        match missing {
            Some(dep) => Attempt::Missing(dep),
            None => Attempt::Done(outputs),
        }
    }

    fn compute(&self, step: usize) -> Outputs {
        let Some(decl) = self.program.steps.get(step) else {
            return Outputs::new();
        };
        match &decl.kind {
            StepKind::Node(node) => self.run_node(node),
            StepKind::Read { input, ty } => BTreeMap::from([(
                "value".to_owned(),
                match ty {
                    Some(ty) => self.read_as(input, *ty),
                    None => self.read(input),
                },
            )]),
            StepKind::Texel { size, level } => {
                let size = self.read(size);
                let at = |i: usize| size.get(i).copied().unwrap_or(1.0);
                let (base, tall, levels) = (at(0), at(1), at(2));
                let wanted = level.as_ref().map_or(0.0, |l| {
                    self.read_as(l, WgslType::I32)
                        .first()
                        .copied()
                        .unwrap_or(0.0)
                });
                let clamped = wanted.max(0.0).min(levels - 1.0);
                let width = (base / 2f64.powf(clamped)).floor().max(1.0);
                let height = (tall / 2f64.powf(clamped)).floor().max(1.0);
                BTreeMap::from([
                    ("size".to_owned(), vec![width, height]),
                    (
                        "texel".to_owned(),
                        vec![
                            f64::from((1.0 / width) as f32),
                            f64::from((1.0 / height) as f32),
                        ],
                    ),
                    ("levels".to_owned(), vec![levels]),
                ])
            }
            StepKind::Repeat(repeat) => self.run_repeat(repeat),
        }
    }

    fn run_node(&self, step: &NodeStep) -> Outputs {
        let inputs = StepInputs { values: self, step };
        let params: BTreeMap<String, Vec<f64>> = step
            .params
            .iter()
            .map(|(key, input)| (key.clone(), self.read_as(input, WgslType::F32)))
            .collect();
        (step.cpu.0)(&CpuCtx {
            inputs: &inputs,
            input_types: &step.input_types,
            output_types: &step.output_types,
            output_type: step.output_type,
            resolved_inputs: &step.resolved_inputs,
            data: &step.data,
            params: &params,
        })
    }

    fn run_repeat(&self, repeat: &RepeatStep) -> Outputs {
        let wanted = self
            .read_as(&repeat.iterations, WgslType::I32)
            .first()
            .copied()
            .unwrap_or(0.0);
        let count = wanted.max(0.0).min(f64::from(repeat.max)) as usize;
        let mut state: Outputs = repeat
            .items
            .iter()
            .map(|i| (i.id.clone(), self.read_as(&i.initial, i.ty)))
            .collect();
        for iteration in 0..count {
            self.state.borrow_mut().loops.insert(
                repeat.id.clone(),
                LoopState {
                    iteration,
                    state: state.clone(),
                },
            );
            self.forget(&repeat.id);
            // Computed while the loop runs, so the body's steps see its state.
            for item in &repeat.items {
                self.prepare(&item.next);
            }
            state = repeat
                .items
                .iter()
                .map(|i| (i.id.clone(), self.read_as(&i.next, i.ty)))
                .collect();
        }
        self.state.borrow_mut().loops.remove(&repeat.id);
        self.forget(&repeat.id);
        state
    }

    /// Computes the step an input reads from, if it's not yet.
    fn prepare(&self, input: &FrameInput) {
        if let InputFrom::Ref { reference } = &input.from {
            self.ensure(reference.step);
        }
    }

    fn forget(&self, loop_id: &str) {
        let mut state = self.state.borrow_mut();
        for &index in self.bodies.get(loop_id).into_iter().flatten() {
            if let Some(slot) = state.memo.get_mut(index) {
                *slot = None;
            }
        }
    }

    fn read(&self, input: &FrameInput) -> Value {
        match &input.from {
            InputFrom::Literal { literal } => literal.clone(),
            InputFrom::Ref { reference } => self.value(reference),
            InputFrom::Source { source } => source_value(source, &self.env),
            InputFrom::Loop { loop_id, item } => {
                let state = self.state.borrow();
                let current = state.loops.get(loop_id);
                if item == ITERATION_HANDLE {
                    return vec![current.map_or(0.0, |l| l.iteration as f64)];
                }
                current
                    .and_then(|l| l.state.get(item))
                    .cloned()
                    .unwrap_or_else(|| vec![0.0])
            }
        }
    }

    fn read_as(&self, input: &FrameInput, ty: WgslType) -> Value {
        convert(&self.read(input), input.ty, ty)
    }
}

/// The inputs of a node step, as its CPU implementation reads them.
struct StepInputs<'s, 'a, 'e> {
    values: &'s FrameValues<'a, 'e>,
    step: &'s NodeStep,
}

impl CpuInputs for StepInputs<'_, '_, '_> {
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
            .map_or_else(|| vec![0.0], |i| self.values.read_as(i, ty))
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
            .map(|list| list.iter().map(|i| self.values.read_as(i, ty)).collect())
            .unwrap_or_default()
    }

    fn is_present(&self, id: &str) -> bool {
        self.step.present.iter().any(|p| p == id)
    }
}

/// The values of a frame program's outputs `refs`, flattened, one f32 per
/// component, each as `FrameValues::value` gives it.
pub fn evaluate_frame(program: &FrameProgram, env: FrameEnv<'_>, refs: &[FrameRef]) -> Vec<f32> {
    let values = FrameValues::new(program, env);
    refs.iter()
        .flat_map(|r| values.value(r))
        .map(|v| v as f32)
        .collect()
}

/// The outputs of a program's steps that are the same for a whole frame
/// (they read no pass size, loop iteration or texture size), kept from one
/// evaluation of a frame to the next of the same frame.
pub struct FrameCache {
    constant: Vec<bool>,
    outputs: Vec<Option<Outputs>>,
}

impl FrameCache {
    pub fn new(program: &FrameProgram, bodies: &LoopBodies) -> Self {
        Self {
            constant: frame_constant_steps(program, bodies),
            outputs: vec![None; program.steps.len()],
        }
    }

    /// Keeps the outputs an evaluation computed of steps that are the same
    /// for the whole frame.
    fn keep(&mut self, memo: Vec<Option<Outputs>>) {
        for (index, outputs) in memo.into_iter().enumerate() {
            if let Some(outputs) = outputs
                && self.constant.get(index).copied() == Some(true)
                && let Some(slot) = self.outputs.get_mut(index)
                && slot.is_none()
            {
                *slot = Some(outputs);
            }
        }
    }

    /// Forgets what was kept, for another frame.
    pub fn clear(&mut self) {
        self.outputs.iter_mut().for_each(|o| *o = None);
    }
}

/// Which steps are the same for a whole frame: those outside loops that
/// don't vary (see `varying_steps`).
pub fn frame_constant_steps(program: &FrameProgram, bodies: &LoopBodies) -> Vec<bool> {
    let varies = varying_steps(program, bodies);
    program
        .steps
        .iter()
        .zip(&varies)
        .map(|(step, varies)| step.loop_id.is_none() && !varies)
        .collect()
}

/// Which steps read, through the steps they read, what changes within a
/// frame: the pass size, a loop's iteration or a texture's size. A repeat
/// step varies if its body does. Steps read only earlier ones.
fn varying_steps(program: &FrameProgram, bodies: &LoopBodies) -> Vec<bool> {
    let reads_varying = |input: &FrameInput, varies: &[bool]| match &input.from {
        InputFrom::Source { source } => matches!(
            source,
            FrameSource::PassSize | FrameSource::Iteration(_) | FrameSource::TextureSize(_)
        ),
        InputFrom::Ref { reference } => varies.get(reference.step).copied().unwrap_or(true),
        InputFrom::Literal { .. } | InputFrom::Loop { .. } => false,
    };
    let mut varies = vec![false; program.steps.len()];
    for (index, step) in program.steps.iter().enumerate() {
        let mut found = step_inputs(step)
            .into_iter()
            .any(|i| reads_varying(i, &varies));
        if let StepKind::Repeat(repeat) = &step.kind {
            found |= bodies.get(&repeat.id).into_iter().flatten().any(|&b| {
                // A body step after its repeat step would read something not computed yet.
                b >= index || varies[b]
            });
        }
        varies[index] = found;
    }
    varies
}

/// How many floats `evaluate_frame_slots` writes for each value: its length,
/// then its components, zero past its end.
pub const FRAME_SLOT_WIDTH: usize = 17;

/// The values of a frame program's outputs `refs`, all from one evaluation,
/// so steps that several read are computed once, as are those `cache` keeps
/// from evaluations of the same frame. Each value takes
/// `FRAME_SLOT_WIDTH` floats of `out`, in the order of `refs`, as many as
/// fit; components past the slot's room are dropped.
pub fn evaluate_frame_slots<'r>(
    program: &FrameProgram,
    bodies: &LoopBodies,
    env: FrameEnv<'_>,
    cache: &mut FrameCache,
    refs: impl IntoIterator<Item = &'r FrameRef>,
    out: &mut [f32],
) {
    let values = FrameValues::with_cache(program, bodies, env, cache);
    for (reference, slot) in refs
        .into_iter()
        .zip(out.as_chunks_mut::<FRAME_SLOT_WIDTH>().0.iter_mut())
    {
        let value = values.value(reference);
        let kept = value.len().min(FRAME_SLOT_WIDTH - 1);
        slot[0] = kept as f32;
        for (i, component) in slot[1..].iter_mut().enumerate() {
            *component = value.get(i).map_or(0.0, |v| *v as f32);
        }
    }
    let memo = values.into_memo();
    cache.keep(memo);
}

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
    memo: OutputTable<Option<CompiledFrameValue>>,
    zones: FxHashMap<String, usize>,
    iterations: FxHashMap<String, FrameRef>,
    sized: BTreeMap<String, TextureSource>,
    uniforms: FxIndexMap<String, UniformValue>,
    uniform_inputs: FxIndexMap<String, UniformInput>,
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
        let mut state = State::default();
        if let Some(reusing) = &reusing {
            (state.steps, state.dynamics) = reusing.prefix();
        }
        let analysis = FrameValueAnalysis::reusing(graph, sources.clone(), reusing.clone());
        let compiler = Rc::new(Self {
            reusing,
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

    /// The values of the uniforms its program reads.
    pub fn uniforms(&self) -> Vec<(String, UniformValue)> {
        self.state
            .borrow()
            .uniforms
            .iter()
            .map(|(n, v)| (n.clone(), v.clone()))
            .collect()
    }

    /// The inputs the uniforms its program reads are, by uniform name, in the order made.
    pub fn uniform_inputs(&self) -> Vec<(String, UniformInput)> {
        self.state
            .borrow()
            .uniform_inputs
            .iter()
            .map(|(n, i)| (n.clone(), i.clone()))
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
        }
    }

    /// What reads the earlier plan this one reuses, if any.
    pub fn reuse(&self) -> Option<&Reusing<'g>> {
        self.reusing.as_deref()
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
            self.reusing.as_ref().map(|r| r.previous),
        )
    }

    /// The program of everything compiled, taken out: compiling more then starts a new one.
    pub fn take_program(&self) -> FrameProgram {
        FrameProgram {
            steps: std::mem::take(&mut self.state.borrow_mut().steps),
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
        if let Some(known) = self.state.borrow().memo.get(instance.id, node, handle) {
            return known.clone();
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
            return value.clone();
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
            .insert(instance.id, node, handle, result.clone());
        result
    }

    /// Registers the uniforms an earlier plan's value reads, through the
    /// steps it reads, which this program starts with.
    fn import(&self, reusing: &Reusing<'g>, value: &CompiledFrameValue) {
        let mut stack = match &value.input.from {
            InputFrom::Ref { reference } => vec![reference.step],
            InputFrom::Source {
                source: FrameSource::Uniform(name),
            } => {
                self.import_uniform(reusing, name);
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
            let mut read = |input: &FrameInput| match &input.from {
                InputFrom::Ref { reference } => stack.push(reference.step),
                InputFrom::Source {
                    source: FrameSource::Uniform(name),
                } => self.import_uniform(reusing, name),
                _ => {}
            };
            match &steps[at].kind {
                StepKind::Node(node) => {
                    node.inputs
                        .values()
                        .chain(node.operands.values().flatten())
                        .chain(node.params.values())
                        .for_each(&mut read);
                }
                StepKind::Read { input, ty } => {
                    read(input);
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
                                output: "value".to_owned(),
                                component: None,
                            });
                    }
                }
                StepKind::Texel { size, level } => {
                    read(size);
                    if let Some(level) = level {
                        read(level);
                    }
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
                // Repeat steps aren't reused.
                StepKind::Repeat(_) => {}
            }
        }
    }

    /// Registers a uniform an earlier plan's value reads, as that plan did.
    fn import_uniform(&self, reusing: &Reusing<'g>, name: &str) {
        let previous = reusing.previous;
        let Some((at, _, input)) = previous.uniform_inputs.get_full(name) else {
            return;
        };
        if std::mem::replace(&mut reusing.uniforms_imported.borrow_mut()[at], true) {
            return;
        }
        let mut state = self.state.borrow_mut();
        // One this plan registered itself holds the value now.
        let indexmap::map::Entry::Vacant(vacant) = state.uniform_inputs.entry(name.to_owned())
        else {
            return;
        };
        vacant.insert(input.clone());
        // Registered together, so the two maps have their names in the same places.
        if let Some((key, value)) = previous.uniforms.get_index(at)
            && key == name
        {
            state.uniforms.insert(name.to_owned(), value.clone());
        }
    }

    /// The links a node's value reads, as (source node index, handle), in the
    /// order of the inputs it reads.
    fn read_links(&self, instance: &Rc<Instance<'g>>, node: usize) -> Vec<(usize, String)> {
        let mut found = Vec::new();
        let mut add = |input: &str| {
            for (e, source) in instance.feeds_at(node) {
                if e.target_handle == input
                    && let Some(source) = source
                {
                    found.push((source, e.source_handle.clone()));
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
        // Each node's links are found once, though the walk asks for them thrice.
        type Links = Rc<[(usize, String)]>;
        let links: RefCell<FxHashMap<usize, Links>> = RefCell::default();
        let links_of = |id: usize| -> Links {
            if let Some(known) = links.borrow().get(&id) {
                return known.clone();
            }
            let found: Links = self.read_links(instance, id).into();
            links.borrow_mut().insert(id, found.clone());
            found
        };
        visit_upstream(
            node,
            |&id: &usize| links_of(id).iter().map(|(s, _)| *s).collect(),
            |&id: &usize| {
                links_of(id)
                    .iter()
                    .all(|(s, h)| self.state.borrow().memo.contains(instance.id, *s, h))
            },
            |&id: &usize| {
                for (s, h) in links_of(id).iter() {
                    self.compile_at(instance, *s, h);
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

    /// `input_arg` for the node at `node` of an instance already looked up.
    pub fn input_arg_in(
        &self,
        instance: &Rc<Instance<'g>>,
        node: usize,
        input: &str,
        component: usize,
    ) -> Option<FrameArg> {
        let value = self.input(instance, node, input)?;
        Some(self.as_arg(&value, component))
    }

    /// The iteration a loop of the plan is at, for a step or shader to read.
    pub fn iteration(&self, loop_id: &str) -> FrameRef {
        if let Some(known) = self.state.borrow().iterations.get(loop_id) {
            return known.clone();
        }
        let reference = self.push(
            FrameStep {
                loop_id: None,
                kind: StepKind::Read {
                    input: FrameInput::source(
                        FrameSource::Iteration(loop_id.to_owned()),
                        WgslType::I32,
                    ),
                    ty: None,
                },
            },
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

    fn push(&self, step: FrameStep, dynamic: bool, output: &str) -> FrameRef {
        let mut state = self.state.borrow_mut();
        state.steps.push(Rc::new(step));
        state.dynamics.push(dynamic);
        FrameRef {
            step: state.steps.len() - 1,
            output: output.to_owned(),
            component: None,
        }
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
        self.push(
            FrameStep {
                loop_id,
                kind: StepKind::Read { input, ty },
            },
            true,
            "value",
        )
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
            .filter(|o| !o.ty.is_texture())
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
                .cloned()
                .flatten();
            at = outer;
        }
    }

    /// The loop a node of an instance runs in, if it's in a repeat zone.
    fn loop_of(&self, instance: &Rc<Instance<'g>>, node: &str) -> Option<String> {
        let zone = instance.zones.node_zone.get(node).cloned().flatten();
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
                    FrameStep {
                        loop_id,
                        kind: StepKind::Texel {
                            size,
                            level: Some(level.input),
                        },
                    },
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
                Some(ZoneKind::Simulation | ZoneKind::Passes) => None,
                None => self.compile_node(instance, index, handle),
            },
        }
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
        let ty = types.input_type(input_id).filter(|t| !t.is_texture())?;
        let stored = node
            .data
            .values
            .get(input_id)
            .or_else(|| descriptor.default_value(input_id));
        if self.scoped(instance) {
            let def = descriptor.inputs.iter().find(|i| i.id == input_id);
            if def.is_none_or(|d| input_control(d, ty).is_uniform()) {
                let input = UniformInput {
                    node: node.id.clone(),
                    input: input_id.to_owned(),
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
                node: node_id.to_owned(),
                input: param.key.clone(),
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
    fn register_uniform(&self, input: UniformInput, value: UniformValue) -> String {
        let name = uniform_name(&input.node, &input.input);
        let mut state = self.state.borrow_mut();
        state.uniforms.insert(name.clone(), value);
        state.uniform_inputs.insert(name.clone(), input);
        name
    }

    fn step_shape(&self, types: &Rc<ResolvedNodeTypes>) -> StepShape {
        let key = Rc::as_ptr(types) as usize;
        if let Some((_, shape)) = self.state.borrow().shapes.get(&key) {
            return shape.clone();
        }
        let input_types = if types.input_types.values().any(|t| t.is_texture()) {
            types
                .input_types
                .iter()
                .filter(|(_, t)| !t.is_texture())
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
            .or_insert_with(|| Rc::new(node.data.clone()))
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
            present: instance
                .feeds_at(index)
                .map(|(e, _)| e.target_handle.clone())
                .collect(),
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
            let folded = fold_step(step);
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
            FrameStep {
                loop_id,
                kind: StepKind::Node(Box::new(step)),
            },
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
                .filter(|o| !o.ty.is_texture())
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
                    .push(
                        FrameStep {
                            loop_id: parent,
                            kind: StepKind::Repeat(step),
                        },
                        true,
                        handle,
                    )
                    .step;
                self.state.borrow_mut().zones.insert(loop_id, index);
                index
            }
        };
        let ty = item_type(handle)?;
        Some(self.reference(
            FrameRef {
                step: index,
                output: handle.to_owned(),
                component: None,
            },
            ty,
        ))
    }
}

/// A node step computed alone, with no dynamic inputs, by its CPU code.
fn fold_step(step: NodeStep) -> Outputs {
    let program = FrameProgram::new(vec![FrameStep {
        loop_id: None,
        kind: StepKind::Node(Box::new(step)),
    }]);
    let env = FrameEnv {
        canvas: Size::new(1, 1),
        pass_size: Size::new(1, 1),
        ..FrameEnv::default()
    };
    FrameValues::new(&program, env).step_outputs(0)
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
}

/// The frame values a texture's size (or a video's time) reads.
pub(super) fn texture_refs(texture: &TextureSource) -> Vec<&FrameRef> {
    let size = match texture {
        TextureSource::Render { size, .. } | TextureSource::State { size, .. } => Some(size),
        TextureSource::Loop(source) => Some(&source.size),
        TextureSource::Media { .. } | TextureSource::Empty => None,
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
