//! A program of steps over registers, run by one executor for every batch: a
//! frame's values (a batch of one) and a block of samples. Each step reads its
//! operands from registers, sources or constants and writes its outputs to
//! registers. A register holds one value for the whole batch, or one value
//! per element of it.
//!
//! A program is generic over its step kind: a frame program holds the frame's
//! kinds only, so a player that runs one never names the block or pixel tiers'.

use graph_math::curve::CurvePoint;

use crate::block::State;
use crate::dsp::StateKind;
use crate::exec::Elements;
use crate::kernel::Kernel;
use crate::value::{Lanes, Ty};

/// What a program reads from the runtime, each frame.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Source {
    Time,
    Delta,
    Frame,
    Canvas,
    PassSize,
    /// The iteration of a loop, by the loop's id.
    Iteration(String),
    /// The size of a resource, by id, and how many mip levels it has.
    TextureSize(String),
    /// The length of a buffer resource, by id, read as the width of its size.
    BufferLength(String),
    /// The value of a Block to Frame node, by its id.
    Block(String),
    /// A live value the host measures, by its name (see `live`): one number.
    Live(String),
    /// A uniform, by name.
    Uniform(String),
}

impl Source {
    /// Whether the source's value changes only when its input changes (the canvas, a uniform),
    /// not within a frame or with time. A `Stable` step reads only these, and its
    /// value is kept until one of them changes. Pass sizes, sizes and loop iterations differ
    /// within a frame, so they are never stable.
    pub fn is_stable(&self) -> bool {
        match self {
            Self::Canvas | Self::Uniform(_) => true,
            Self::PassSize
            | Self::TextureSize(_)
            | Self::BufferLength(_)
            | Self::Time
            | Self::Delta
            | Self::Frame
            | Self::Iteration(_)
            | Self::Block(_)
            | Self::Live(_) => false,
        }
    }
}

/// The iteration of a loop, by id.
pub type IterationFn<'a> = &'a dyn Fn(&str) -> Option<f64>;

/// The size of a resource at its mip levels, by id.
pub type TextureSizeFn<'a> = &'a dyn Fn(&str) -> Option<([u32; 2], Option<u32>)>;

/// The value of a block-rate node reduced to a frame, by its id.
pub type BlockFn<'a> = &'a dyn Fn(&str) -> Option<f64>;

/// The value the host gave a live value, by its name: none until it gives one.
pub type LiveFn<'a> = &'a dyn Fn(&str) -> Option<f64>;

/// The environment a frame's sources are read in.
pub struct Env<'a> {
    pub time: f64,
    pub delta: f64,
    pub frame: f64,
    /// Width and height in pixels.
    pub canvas: [u32; 2],
    pub pass_size: [u32; 2],
    pub iteration: Option<IterationFn<'a>>,
    pub texture_size: Option<TextureSizeFn<'a>>,
    pub blocks: Option<BlockFn<'a>>,
    pub live: Option<LiveFn<'a>>,
    pub uniforms: &'a [(String, &'a [f64])],
}

/// The value of a source in `env`.
pub fn source_value(source: &Source, env: &Env<'_>) -> Lanes {
    match source {
        Source::Time => Lanes::scalar(env.time),
        Source::Delta => Lanes::scalar(env.delta),
        Source::Frame => Lanes::scalar(env.frame),
        Source::Canvas => pair(env.canvas),
        Source::PassSize => pair(env.pass_size),
        Source::Iteration(id) => Lanes::scalar(env.iteration.and_then(|f| f(id)).unwrap_or(0.0)),
        Source::TextureSize(id) => {
            let (size, levels) = env
                .texture_size
                .and_then(|f| f(id))
                .unwrap_or(([1, 1], None));
            Lanes::of(&[
                f64::from(size[0]),
                f64::from(size[1]),
                f64::from(levels.unwrap_or(1)),
            ])
        }
        Source::BufferLength(id) => {
            let length = env
                .texture_size
                .and_then(|f| f(id))
                .map_or(1, |(s, _)| s[0]);
            Lanes::scalar(f64::from(length))
        }
        Source::Block(id) => Lanes::scalar(env.blocks.and_then(|f| f(id)).unwrap_or(0.0)),
        Source::Live(name) => Lanes::scalar(
            env.live
                .and_then(|f| f(name))
                .unwrap_or_else(|| crate::live::default_of(name)),
        ),
        Source::Uniform(name) => env
            .uniforms
            .iter()
            .find(|(n, _)| n == name)
            .map_or_else(|| Lanes::scalar(0.0), |(_, v)| Lanes::of(v)),
    }
}

fn pair(size: [u32; 2]) -> Lanes {
    Lanes::of(&[f64::from(size[0]), f64::from(size[1])])
}

/// Where an operand's value comes from. A register's component is `None` for
/// all of it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Operand {
    Const(Lanes),
    Reg {
        reg: u32,
        component: Option<u8>,
    },
    /// A source's value by index into the program's sources, or for a block
    /// program, a frame value given to each block.
    Source(u32),
    LoopIteration(u32),
    LoopItem {
        repeat: u32,
        reg: u32,
    },
}

/// An operand and the type its value has.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct In {
    pub from: Operand,
    pub ty: Ty,
}

impl In {
    /// An operand of a block-rate program: a constant, a register or a frame value, as `f32`.
    pub const fn f32(from: Operand) -> Self {
        Self { from, ty: Ty::F32 }
    }
}

/// A value of one of a step's outputs: its register, and which component of
/// the program's values it reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Ref {
    pub step: u32,
    pub reg: u32,
    pub component: Option<u8>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum FrameKind {
    /// Applies a kernel, once per element. Any input that's a column (a register
    /// of the whole batch) makes the outputs columns too.
    Kernel {
        kernel: Kernel,
        /// Each input read, and the type it's converted to: none for an input
        /// not given, which reads as a zero.
        ins: Vec<(In, Option<Ty>)>,
        output: Ty,
        input: Ty,
        outs: Vec<u32>,
    },
    /// A value read as `ty` if given.
    Read {
        input: In,
        ty: Option<Ty>,
        out: u32,
    },
    /// An input as it's given to a node, `None` for one not given, then as `coerce` if given.
    Input {
        input: Option<In>,
        ty: Ty,
        coerce: Option<Ty>,
        out: u32,
    },
    /// A texture's size at a mip level (`size`), the step from one texel to the
    /// next (`texel`) and how many levels it has (`levels`).
    Texel {
        size: In,
        level: Option<In>,
        outs: [u32; 3],
    },
    Repeat(Box<Repeat>),
    Curve(Box<Curve>),
    Ramp(Box<Ramp>),
    Pick(Box<Pick>),
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Repeat {
    /// The repeat's index among the program's repeats.
    pub index: u32,
    pub iterations: In,
    pub max: u32,
    pub items: Vec<RepeatItem>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RepeatItem {
    pub initial: In,
    pub next: In,
    pub ty: Ty,
    /// The item's value while the loop runs and once it's done.
    pub reg: u32,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Curve {
    pub points: Vec<CurvePoint>,
    pub factor: Option<In>,
    pub factor_ty: Ty,
    pub value: Option<In>,
    pub value_ty: Ty,
    pub output: Ty,
    pub out: u32,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Ramp {
    pub stops: Vec<RampStop>,
    pub factor: Option<In>,
    pub factor_ty: Ty,
    /// Interpolation, space and hue, each read as its type.
    pub modes: [(Option<In>, Ty); 3],
    pub output: Ty,
    pub out: u32,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RampStop {
    pub position: Option<In>,
    pub color: Option<In>,
    pub color_ty: Ty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PickMode {
    /// The case whose value is the selector's, the first when none is.
    Match,
    /// The case at the index, the nearest when out of range.
    Index,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Pick {
    pub mode: PickMode,
    pub selector: Option<In>,
    pub selector_ty: Ty,
    pub cases: Vec<PickCase>,
    pub out: u32,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PickCase {
    pub value: i64,
    pub input: Option<In>,
    pub ty: Ty,
}

#[derive(Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Step<K> {
    /// The repeat whose body it's in, as an index of the program's repeats plus one; zero outside loops.
    pub scope: u32,
    /// How its value is kept between runs: see `Reuse`.
    pub reuse: Reuse,
    /// What it does and the steps it reads, shared so a program lowered after another one takes
    /// up its steps without copying them. `kind` and `deps` are read through it.
    body: std::rc::Rc<StepBody<K>>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StepBody<K> {
    /// The steps it reads.
    pub deps: Deps,
    pub kind: K,
}

/// The steps a step reads, held in the step's own allocation when there are few.
#[derive(Clone, Debug)]
pub enum Deps {
    Inline(u8, [u32; 3]),
    Heap(Box<[u32]>),
}

impl std::ops::Deref for Deps {
    type Target = [u32];

    fn deref(&self) -> &[u32] {
        match self {
            Self::Inline(len, items) => &items[..usize::from(*len)],
            Self::Heap(items) => items,
        }
    }
}

impl PartialEq for Deps {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl From<Vec<u32>> for Deps {
    fn from(deps: Vec<u32>) -> Self {
        if deps.len() <= 3 {
            let mut items = [0; 3];
            items[..deps.len()].copy_from_slice(&deps);
            Self::Inline(deps.len() as u8, items)
        } else {
            Self::Heap(deps.into())
        }
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for Deps {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (**self).serialize(serializer)
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Deps {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<u32>::deserialize(deserializer).map(Self::from)
    }
}

impl<K> Clone for Step<K> {
    fn clone(&self) -> Self {
        Self {
            scope: self.scope,
            reuse: self.reuse,
            body: self.body.clone(),
        }
    }
}

impl<K> std::ops::Deref for Step<K> {
    type Target = StepBody<K>;

    fn deref(&self) -> &StepBody<K> {
        &self.body
    }
}

/// How a step's value is kept between runs of a program. `Stable` implies `Frame`: a stable step
/// is the same for the whole frame, and its value changes only when a source it reads does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Reuse {
    /// Run every time it's reached.
    #[default]
    Varies,
    /// The same for the whole frame: run once per frame, its value kept for later passes.
    Frame,
    /// Reads only uniforms, constants and the canvas, and frame steps that do: run again only when
    /// one of those changes (see `Source::is_stable`).
    Stable,
}

impl<K> Step<K> {
    pub fn new(scope: u32, deps: Vec<u32>, reuse: Reuse, kind: K) -> Self {
        Self {
            scope,
            reuse,
            body: std::rc::Rc::new(StepBody {
                deps: deps.into(),
                kind,
            }),
        }
    }

    /// The step with other dependencies.
    #[must_use]
    pub fn with_deps(&self, deps: Vec<u32>) -> Self
    where
        K: Clone,
    {
        Self::new(self.scope, deps, self.reuse, self.kind.clone())
    }

    /// The step with another reuse, sharing what it does.
    #[must_use]
    pub fn with_reuse(&self, reuse: Reuse) -> Self {
        Self {
            reuse,
            ..Self::clone(self)
        }
    }

    /// A step outside loops that reads no other step and varies.
    /// Block programs run every step each block, so their dependencies go unused.
    pub fn of(kind: K) -> Self {
        Self::new(0, Vec::new(), Reuse::Varies, kind)
    }
}

/// A program: its steps, the registers they write, and what the runtime
/// supplies. Frame programs run with a batch of one; block programs run
/// every step over `batch` samples.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Program<K> {
    pub batch: u32,
    pub steps: Vec<Step<K>>,
    /// Each step's registers, by output handle.
    pub outputs: Vec<std::rc::Rc<[(String, u32)]>>,
    /// Each register's length: `batch` for a column, one for a value of the whole batch.
    pub lens: Vec<u32>,
    /// The sources whose values `run` takes, in order.
    pub sources: Vec<Source>,
    pub repeats: u32,
    /// The loops, textures, block values, live values and uniforms the sources read, in
    /// input order: the layout of a flat input array (see `Program::input_length`).
    pub loops: Vec<String>,
    pub textures: Vec<String>,
    pub blocks: Vec<String>,
    /// The live values' names.
    pub live: Vec<String>,
    /// Each uniform's name and component count.
    pub uniforms: Vec<(String, u8)>,
    /// Each state slot's key: a slot is carried to another program's slot with the same key.
    pub state_keys: Vec<u64>,
    pub state_kinds: Vec<StateKind>,
    /// The number of frame outputs (Hold steps) a block program writes.
    pub frame_outputs: u32,
}

/// The number of leading inputs: time, delta, frame, canvas width and height,
/// pass width and height.
pub const FIXED_INPUTS: usize = 7;

/// Where a source's value is in a flat array of inputs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputSlot {
    /// One float, at this index.
    Scalar(usize),
    /// Two floats, width then height.
    Size(usize),
    /// A loop's iteration, NaN when it isn't running.
    Iteration(usize),
    /// Width, height and mip levels; `None` when the texture isn't in the layout.
    Texture(Option<usize>),
    /// A buffer's length, in the first of its three size inputs.
    Length(Option<usize>),
    /// Its components, from this index.
    Uniform(usize, usize),
    Missing,
}

impl<K: StepKind> Program<K> {
    /// A program of `steps` over batches of `batch` elements. `state_keys` has
    /// one key per state slot the steps name. Each register's length follows
    /// from what writes it, and the state kinds from the steps that use them.
    pub fn new(batch: usize, steps: Vec<Step<K>>, state_keys: Vec<u64>) -> Self {
        let batch = batch.max(1) as u32;
        let lens = register_lens(batch, &steps, Vec::new());
        let mut state_kinds = vec![StateKind::Idle; state_keys.len()];
        let mut frame_outputs = 0;
        for step in &steps {
            if let Some(out) = step.kind.frame_output() {
                frame_outputs = frame_outputs.max(out + 1);
            }
            if let Some((state, kind)) = step.kind.state(batch, &lens)
                && let Some(slot) = state_kinds.get_mut(state as usize)
            {
                *slot = kind;
            }
        }
        Self {
            batch,
            steps,
            outputs: Vec::new(),
            lens,
            sources: Vec::new(),
            repeats: 0,
            loops: Vec::new(),
            textures: Vec::new(),
            blocks: Vec::new(),
            live: Vec::new(),
            uniforms: Vec::new(),
            state_keys,
            state_kinds,
            frame_outputs,
        }
    }

    pub fn batch(&self) -> usize {
        self.batch as usize
    }

    /// The number of elements register `reg` holds.
    pub fn column_len(&self, reg: u32) -> usize {
        self.lens.get(reg as usize).map_or(0, |&len| len as usize)
    }

    /// The register of output `handle` of `step`, if the program has it.
    pub fn output_register(&self, step: usize, handle: &str) -> Option<u32> {
        self.outputs
            .get(step)?
            .iter()
            .find(|(h, _)| h == handle)
            .map(|(_, reg)| *reg)
    }

    /// Whether `step` is outside every loop.
    pub fn is_top_level(&self, step: usize) -> bool {
        self.steps.get(step).is_some_and(|s| s.scope == 0)
    }

    pub fn source_values(&self, env: &Env<'_>) -> Vec<Lanes> {
        self.sources.iter().map(|s| source_value(s, env)).collect()
    }

    /// The number of floats in a flat array of inputs.
    pub fn input_length(&self) -> usize {
        self.uniform_base()
            + self
                .uniforms
                .iter()
                .map(|(_, c)| usize::from(*c))
                .sum::<usize>()
    }

    /// Where each of `sources` is in the flat inputs.
    pub fn input_slots(&self) -> Vec<InputSlot> {
        let texture_base = FIXED_INPUTS + self.loops.len();
        let block_base = self.block_base();
        let live_base = self.live_base();
        let uniform_base = self.uniform_base();
        let mut at = uniform_base;
        let mut uniform_at = std::collections::BTreeMap::new();
        for (name, components) in &self.uniforms {
            uniform_at.insert(name.as_str(), (at, usize::from(*components)));
            at += usize::from(*components);
        }
        self.sources
            .iter()
            .map(|source| match source {
                Source::Time => InputSlot::Scalar(0),
                Source::Delta => InputSlot::Scalar(1),
                Source::Frame => InputSlot::Scalar(2),
                Source::Canvas => InputSlot::Size(3),
                Source::PassSize => InputSlot::Size(5),
                Source::Iteration(id) => self
                    .loops
                    .iter()
                    .position(|l| l == id)
                    .map_or(InputSlot::Missing, |i| {
                        InputSlot::Iteration(FIXED_INPUTS + i)
                    }),
                Source::TextureSize(id) => InputSlot::Texture(
                    self.textures
                        .iter()
                        .position(|t| t == id)
                        .map(|i| texture_base + 3 * i),
                ),
                Source::BufferLength(id) => InputSlot::Length(
                    self.textures
                        .iter()
                        .position(|t| t == id)
                        .map(|i| texture_base + 3 * i),
                ),
                Source::Block(id) => self
                    .blocks
                    .iter()
                    .position(|b| b == id)
                    .map_or(InputSlot::Missing, |i| InputSlot::Scalar(block_base + i)),
                Source::Live(name) => self
                    .live
                    .iter()
                    .position(|l| l == name)
                    .map_or(InputSlot::Missing, |i| InputSlot::Scalar(live_base + i)),
                Source::Uniform(name) => uniform_at
                    .get(name.as_str())
                    .map_or(InputSlot::Missing, |&(at, n)| InputSlot::Uniform(at, n)),
            })
            .collect()
    }

    /// The sources' values at `slots` (from `input_slots`) into `out`, which keeps its allocation once grown.
    pub fn source_lanes_into(slots: &[InputSlot], inputs: &[f32], out: &mut Vec<Lanes>) {
        out.clear();
        out.extend(slots.iter().map(|&slot| slot_lanes(slot, inputs)));
    }

    /// Where the block values start in the flat inputs, one float each.
    pub fn block_base(&self) -> usize {
        FIXED_INPUTS + self.loops.len() + 3 * self.textures.len()
    }

    /// Where the live values start in the flat inputs, one float each: after the block values.
    pub fn live_base(&self) -> usize {
        self.block_base() + self.blocks.len()
    }

    /// Where the uniforms start in the flat inputs.
    pub fn uniform_base(&self) -> usize {
        self.live_base() + self.live.len()
    }
}

/// The length of each register the steps write, starting from `lens` for the registers they don't.
pub(crate) fn register_lens<K: StepKind>(
    batch: u32,
    steps: &[Step<K>],
    mut lens: Vec<u32>,
) -> Vec<u32> {
    for step in steps {
        step.kind.set_loop_lens(batch, &mut lens);
    }
    for step in steps {
        step.kind.set_lens(batch, &mut lens);
    }
    lens
}

/// A source's value from the flat inputs, as the layout of `Program::input_slots` places it.
fn slot_lanes(slot: InputSlot, inputs: &[f32]) -> Lanes {
    let size = |at: usize| {
        Lanes::of(&[
            f64::from(inputs[at].round() as u32),
            f64::from(inputs[at + 1].round() as u32),
        ])
    };
    match slot {
        InputSlot::Scalar(at) => Lanes::scalar(f64::from(inputs[at])),
        InputSlot::Size(at) => size(at),
        InputSlot::Iteration(at) => {
            let value = f64::from(inputs[at]);
            Lanes::scalar(if value.is_nan() { 0.0 } else { value })
        }
        InputSlot::Texture(Some(at)) if !inputs[at].is_nan() => {
            let levels = inputs[at + 2].round() as u32;
            let mut value = size(at);
            value.v[2] = f64::from(if levels > 0 { levels } else { 1 });
            value.n = 3;
            value
        }
        InputSlot::Texture(_) => Lanes::of(&[1.0, 1.0, 1.0]),
        InputSlot::Length(Some(at)) if !inputs[at].is_nan() => {
            Lanes::scalar(f64::from(inputs[at].round() as u32))
        }
        InputSlot::Length(_) => Lanes::scalar(1.0),
        InputSlot::Uniform(at, components) => {
            let mut value = Lanes::scalar(0.0);
            value.n = components.min(crate::value::LANES);
            for (lane, input) in value.v.iter_mut().zip(&inputs[at..at + value.n]) {
                *lane = f64::from(*input);
            }
            value
        }
        InputSlot::Missing => Lanes::scalar(0.0),
    }
}

/// How many floats a frame's result slot holds: the value's length, then its components.
pub const FRAME_SLOT_WIDTH: usize = 17;

/// Writes a value into a slot of `FRAME_SLOT_WIDTH` floats: its length, then its components.
pub fn write_slot(slot: &mut [f32], value: &[f64]) {
    let kept = value.len().min(FRAME_SLOT_WIDTH - 1);
    slot[0] = kept as f32;
    for (i, component) in slot[1..].iter_mut().enumerate() {
        *component = value.get(i).map_or(0.0, |v| *v as f32);
    }
}

/// What the executor keeps between runs: the registers, which steps they hold
/// the values of, and the block states.
pub struct Run {
    pub(crate) regs: Vec<Lanes>,
    /// Where each register starts in `regs`, and its length.
    pub(crate) spans: Vec<(usize, usize)>,
    /// Whether every register holds one value (a batch of one), so a register is its index in `regs`.
    pub(crate) flat: bool,
    /// The frame epoch each constant step was last run in, see `Program::run`.
    pub(crate) stamps: Vec<u64>,
    pub(crate) epoch: u64,
    pub(crate) frame_epoch: u64,
    /// The epoch stable steps' values are kept under, see `Program::run`.
    pub(crate) stable_epoch: u64,
    /// The last value of each source, by source index, as `Program::run` last saw it. Starts as
    /// a value no source has, so the first run sees every stable source change.
    pub(crate) stable_seen: Vec<Lanes>,
    pub(crate) active: Vec<Option<f64>>,
    pub(crate) scratch: Vec<Lanes>,
    pub(crate) indices: Vec<u32>,
    pub(crate) nexts: Vec<Lanes>,
    /// Index lists a step's elements are gathered into, reused between steps.
    pub(crate) lists: Vec<Vec<u32>>,
    /// A ramp's stops, and their converted form, kept between evaluations.
    pub(crate) stops: Vec<(f64, Lanes)>,
    pub(crate) ramp_scratch: Vec<graph_math::ramp::RampColorStop>,
    /// Set by a step whose value registers can't hold.
    pub(crate) overflow: bool,
    pub(crate) states: Vec<State>,
    /// The frame outputs a block program's holds last gave, by index.
    pub(crate) frame_outputs: Vec<f64>,
    /// The frame values a block is given, as sources, kept between blocks.
    pub(crate) frame_sources: Vec<Lanes>,
}

impl<K: StepKind> Program<K> {
    /// A run of the program, with nothing computed yet.
    pub fn run_state(&self) -> Run {
        self.run_state_with(|len| len, self.batch == 1)
    }

    /// `run_state`, with each register's length given by `len_of` from the program's.
    pub(crate) fn run_state_with(&self, len_of: impl Fn(usize) -> usize, flat: bool) -> Run {
        let mut spans = Vec::with_capacity(self.lens.len());
        let mut total = 0;
        for &len in &self.lens {
            let len = len_of(len as usize);
            spans.push((total, len));
            total += len;
        }
        Run {
            regs: vec![Lanes::scalar(0.0); total],
            spans,
            flat,
            stamps: vec![0; self.steps.len()],
            epoch: 0,
            frame_epoch: 0,
            stable_epoch: 1,
            stable_seen: vec![Lanes::unseen(); self.sources.len()],
            active: vec![None; self.repeats as usize],
            scratch: Vec::new(),
            indices: Vec::new(),
            nexts: Vec::new(),
            lists: Vec::new(),
            stops: Vec::new(),
            ramp_scratch: Vec::new(),
            overflow: false,
            states: K::initial_states(&self.state_kinds),
            frame_outputs: vec![0.0; self.frame_outputs as usize],
            frame_sources: Vec::new(),
        }
    }

    /// A run of this program whose states are those of `earlier`, a run of
    /// `previous`, where a slot has the same key in both. Other slots start
    /// at their beginning, so an edit resets what it changed and nothing else.
    pub fn run_state_from(&self, previous: &Self, earlier: &Run) -> Run {
        let mut run = self.run_state();
        for (slot, key) in self.state_keys.iter().enumerate() {
            let Some(from) = previous.state_keys.iter().position(|k| k == key) else {
                continue;
            };
            if previous.state_kinds[from] == self.state_kinds[slot] {
                run.states[slot] = earlier.states[from].clone();
            }
        }
        run
    }
}

impl Run {
    /// Element `i` of register `reg`: a register of one value is that value for every element.
    #[inline]
    pub(crate) fn reg(&self, reg: u32, i: usize) -> Lanes {
        if self.flat {
            return self.regs[reg as usize];
        }
        let (base, len) = self.spans[reg as usize];
        self.regs[base + i.min(len - 1)]
    }

    #[inline]
    pub(crate) fn put(&mut self, reg: u32, i: usize, value: Lanes) {
        if self.flat {
            self.regs[reg as usize] = value;
            return;
        }
        let (base, len) = self.spans[reg as usize];
        self.regs[base + i.min(len - 1)] = value;
    }

    pub(crate) fn take_list(&mut self) -> Vec<u32> {
        self.lists.pop().unwrap_or_default()
    }

    pub(crate) fn give_list(&mut self, mut list: Vec<u32>) {
        list.clear();
        self.lists.push(list);
    }

    /// The number of elements register `reg` holds.
    pub(crate) fn len_of(&self, reg: u32) -> usize {
        self.spans[reg as usize].1
    }

    /// The first component of each element of register `reg`, in order.
    pub fn elements(&self, reg: u32) -> impl Iterator<Item = f64> + '_ {
        (0..self.len_of(reg)).map(move |i| self.reg(reg, i).v[0])
    }

    /// The first component of register `reg`'s first element: a value of the whole batch.
    pub fn scalar(&self, reg: u32) -> Lanes {
        self.reg(reg, 0)
    }

    /// Frame output `index`, as the last `take_frame` gave it.
    pub fn frame_output(&self, index: u32) -> f64 {
        self.frame_outputs
            .get(index as usize)
            .copied()
            .unwrap_or(0.0)
    }
}

/// An operand's value as element `i` reads it. A whole register, the common
/// operand, is read inline; everything else goes through `read_other`.
#[inline(always)]
pub(crate) fn read(run: &Run, sources: &[Lanes], input: In, i: usize) -> Lanes {
    if let Operand::Reg {
        reg,
        component: None,
    } = input.from
    {
        return run.reg(reg, i);
    }
    read_other(run, sources, input, i)
}

#[inline(never)]
fn read_other(run: &Run, sources: &[Lanes], input: In, i: usize) -> Lanes {
    match input.from {
        Operand::Const(value) => value,
        Operand::Reg { reg, component } => {
            let value = run.reg(reg, i);
            match component {
                None => value,
                Some(c) => {
                    let c = usize::from(c);
                    Lanes::scalar(if c < value.n { value.v[c] } else { 0.0 })
                }
            }
        }
        Operand::Source(index) => sources
            .get(index as usize)
            .copied()
            .unwrap_or_else(|| Lanes::scalar(0.0)),
        Operand::LoopIteration(repeat) => Lanes::scalar(run.active[repeat as usize].unwrap_or(0.0)),
        Operand::LoopItem { repeat, reg } => match run.active[repeat as usize] {
            Some(_) => run.reg(reg, i),
            None => Lanes::scalar(0.0),
        },
    }
}

/// An optional input's value as element `i` and as `to`: an absent input is a single zero.
#[inline]
pub(crate) fn read_as(run: &Run, sources: &[Lanes], input: Option<In>, to: Ty, i: usize) -> Lanes {
    match input {
        Some(input) => read(run, sources, input, i).convert(input.ty, to),
        None => Lanes::scalar(0.0),
    }
}

/// How many elements a step reads from `input`: a column's length, else one.
#[inline]
pub(crate) fn elements_of(run: &Run, input: Option<In>) -> usize {
    match input.map(|input| input.from) {
        Some(Operand::Reg { reg, .. } | Operand::LoopItem { reg, .. }) if !run.flat => {
            run.len_of(reg)
        }
        _ => 1,
    }
}

/// The first component of a value, or zero for none.
pub(crate) trait FirstOrZero {
    fn first_or_zero(self) -> f64;
}

impl FirstOrZero for Lanes {
    fn first_or_zero(self) -> f64 {
        self.as_slice().first().copied().unwrap_or(0.0)
    }
}

/// The widest of several inputs' element counts.
pub(crate) fn widest(run: &Run, inputs: impl IntoIterator<Item = Option<In>>) -> usize {
    if run.flat {
        return 1;
    }
    inputs
        .into_iter()
        .map(|input| elements_of(run, input))
        .max()
        .unwrap_or(1)
}

/// What a program's steps compute. A frame program's steps are `FrameKind`s;
/// the block tier's add the kinds that keep state between blocks.
pub trait StepKind: Clone + std::fmt::Debug + PartialEq {
    /// What the kind's own steps call while they run.
    type Host<'a>: Copy;

    /// Runs a step that isn't a frame kind, for `elements`. Only a schedule's steps come here.
    fn exec(
        &self,
        _run: &mut Run,
        _sources: &[Lanes],
        _elements: Elements<'_>,
        _host: Self::Host<'_>,
    ) {
    }

    /// The frame kind of the step, if it is one.
    fn frame(&self) -> Option<&FrameKind>;

    /// Sets the length of each register the step writes, from the lengths of
    /// its inputs' registers so far.
    fn set_lens(&self, batch: u32, lens: &mut Vec<u32>);

    /// Sets the lengths of registers a step's body reads before the step itself
    /// is visited: a loop's items, which the body's steps take lengths from.
    fn set_loop_lens(&self, _batch: u32, _lens: &mut Vec<u32>) {}

    /// The state slot the step keeps between blocks, and its kind.
    fn state(&self, _batch: u32, _lens: &[u32]) -> Option<(u32, StateKind)> {
        None
    }

    /// The frame output the step writes, for a hold.
    fn frame_output(&self) -> Option<u32> {
        None
    }

    /// The states a run starts with, given the program's state kinds.
    fn initial_states(_kinds: &[StateKind]) -> Vec<State> {
        Vec::new()
    }
}

/// Sets a register's length. Registers below it that nothing has set hold one value.
pub(crate) fn set_len(lens: &mut Vec<u32>, reg: u32, len: u32) {
    let r = reg as usize;
    if lens.len() <= r {
        lens.resize(r + 1, 1);
    }
    lens[r] = len;
}

/// The length of an input's register: a column's length, or one for a value of the whole batch.
pub(crate) fn input_len(lens: &[u32], input: Option<In>) -> u32 {
    match input.map(|input| input.from) {
        Some(Operand::Reg { reg, .. } | Operand::LoopItem { reg, .. }) => {
            lens.get(reg as usize).copied().unwrap_or(1)
        }
        _ => 1,
    }
}

/// The longest of several inputs.
pub(crate) fn widest_len(lens: &[u32], inputs: impl IntoIterator<Item = Option<In>>) -> u32 {
    inputs
        .into_iter()
        .map(|input| input_len(lens, input))
        .max()
        .unwrap_or(1)
}

impl FrameKind {
    /// Calls `visit` with each operand the step reads.
    pub(crate) fn for_each_input(&self, mut visit: impl FnMut(In)) {
        match self {
            Self::Kernel { ins, .. } => ins.iter().for_each(|(input, _)| visit(*input)),
            Self::Read { input, .. } => visit(*input),
            Self::Input { input, .. } => visit_some(&mut visit, *input),
            Self::Texel { size, level, .. } => {
                visit(*size);
                visit_some(&mut visit, *level);
            }
            Self::Repeat(repeat) => {
                visit(repeat.iterations);
                for item in &repeat.items {
                    visit(item.initial);
                    visit(item.next);
                }
            }
            Self::Curve(curve) => {
                visit_some(&mut visit, curve.factor);
                visit_some(&mut visit, curve.value);
            }
            Self::Ramp(ramp) => {
                for stop in &ramp.stops {
                    visit_some(&mut visit, stop.position);
                    visit_some(&mut visit, stop.color);
                }
                visit_some(&mut visit, ramp.factor);
                for (input, _) in &ramp.modes {
                    visit_some(&mut visit, *input);
                }
            }
            Self::Pick(pick) => {
                visit_some(&mut visit, pick.selector);
                for case in &pick.cases {
                    visit_some(&mut visit, case.input);
                }
            }
        }
    }
}

fn visit_some(visit: &mut impl FnMut(In), input: Option<In>) {
    if let Some(input) = input {
        visit(input);
    }
}

impl StepKind for FrameKind {
    type Host<'a> = ();

    fn frame(&self) -> Option<&FrameKind> {
        Some(self)
    }

    fn set_loop_lens(&self, batch: u32, lens: &mut Vec<u32>) {
        if let Self::Repeat(repeat) = self {
            // A loop's items hold a value per element: its count and initial values may vary by element.
            for item in &repeat.items {
                set_len(lens, item.reg, batch);
            }
        }
    }

    fn set_lens(&self, _batch: u32, lens: &mut Vec<u32>) {
        match self {
            Self::Kernel { ins, outs, .. } => {
                let len = widest_len(lens, ins.iter().map(|(input, _)| Some(*input)));
                for &out in outs {
                    set_len(lens, out, len);
                }
            }
            Self::Read { input, out, .. } => {
                let len = input_len(lens, Some(*input));
                set_len(lens, *out, len);
            }
            Self::Input { input, out, .. } => {
                let len = input_len(lens, *input);
                set_len(lens, *out, len);
            }
            Self::Texel { outs, .. } => {
                for &out in outs {
                    set_len(lens, out, 1);
                }
            }
            Self::Repeat(_) => {}
            Self::Curve(curve) => {
                let len = widest_len(lens, [curve.factor, curve.value]);
                set_len(lens, curve.out, len);
            }
            Self::Ramp(ramp) => {
                let inputs = ramp
                    .stops
                    .iter()
                    .flat_map(|stop| [stop.position, stop.color])
                    .chain([ramp.factor])
                    .chain(ramp.modes.iter().map(|(input, _)| *input));
                let len = widest_len(lens, inputs);
                set_len(lens, ramp.out, len);
            }
            Self::Pick(pick) => {
                let inputs =
                    std::iter::once(pick.selector).chain(pick.cases.iter().map(|c| c.input));
                let len = widest_len(lens, inputs);
                set_len(lens, pick.out, len);
            }
        }
    }
}
