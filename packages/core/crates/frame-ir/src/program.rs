//! A frame program lowered to registers: each step reads its operands from
//! registers, sources or constants, and writes its outputs to registers.

use graph_math::curve::CurvePoint;

use crate::kernel::Kernel;
use crate::ops::{curve_lanes, index_switch_case, match_case, ramp_color};
use crate::value::{Lanes, Ty};

/// What a frame program reads from the runtime, each frame.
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
    /// The value of a Block to Frame node, by its id.
    Block(String),
    /// A uniform, by name.
    Uniform(String),
}

/// The iteration of a loop, by id.
pub type IterationFn<'a> = &'a dyn Fn(&str) -> Option<f64>;

/// The size of a resource at its mip levels, by id.
pub type TextureSizeFn<'a> = &'a dyn Fn(&str) -> Option<([u32; 2], Option<u32>)>;

/// The value of a block-rate node reduced to a frame, by its id.
pub type BlockFn<'a> = &'a dyn Fn(&str) -> Option<f64>;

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
        Source::Block(id) => Lanes::scalar(env.blocks.and_then(|f| f(id)).unwrap_or(0.0)),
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
    Reg { reg: u32, component: Option<u8> },
    Source(u32),
    LoopIteration(u32),
    LoopItem { repeat: u32, reg: u32 },
}

/// An operand and the type its value has.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct In {
    pub from: Operand,
    pub ty: Ty,
}

impl In {
    /// The operand's value as `to`. An absent operand (`None`) is a single zero, unconverted.
    pub(crate) fn read(run: &Run, sources: &[Lanes], input: Option<In>, to: Ty) -> Lanes {
        match input {
            Some(input) => read(run, sources, input).convert(input.ty, to),
            None => Lanes::scalar(0.0),
        }
    }
}

/// A value of one of a step's outputs: its register, and which component of
/// the program's values it reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Ref {
    pub step: u32,
    pub reg: u32,
    pub component: Option<u8>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Kind {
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

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Step {
    /// The repeat whose body it's in, as an index of the program's repeats plus one; zero outside loops.
    pub scope: u32,
    /// The steps it reads.
    pub deps: Vec<u32>,
    /// Whether it's the same for the whole frame.
    pub constant: bool,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Program {
    pub steps: Vec<Step>,
    /// Each step's registers, by output handle.
    pub outputs: Vec<Vec<(String, u32)>>,
    pub registers: u32,
    /// The sources whose values `run` takes, in order.
    pub sources: Vec<Source>,
    pub repeats: u32,
    /// The loops, textures, block values and uniforms the sources read, in
    /// input order: the layout of a flat input array (see `Program::input_length`).
    pub loops: Vec<String>,
    pub textures: Vec<String>,
    pub blocks: Vec<String>,
    /// Each uniform's name and component count.
    pub uniforms: Vec<(String, u8)>,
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
    /// Its components, from this index.
    Uniform(usize, usize),
    Missing,
}

impl Program {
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
                Source::Block(id) => self
                    .blocks
                    .iter()
                    .position(|b| b == id)
                    .map_or(InputSlot::Missing, |i| InputSlot::Scalar(block_base + i)),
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

    /// Where the uniforms start in the flat inputs.
    pub fn uniform_base(&self) -> usize {
        self.block_base() + self.blocks.len()
    }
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

impl Program {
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
}

/// What the executor keeps between runs: the registers, and which steps they hold the values of.
pub struct Run {
    pub(crate) regs: Vec<Lanes>,
    /// The epoch each step was last run in.
    pub(crate) stamps: Vec<u64>,
    pub(crate) epoch: u64,
    pub(crate) frame_epoch: u64,
    pub(crate) marked: Vec<bool>,
    pub(crate) order: Vec<u32>,
    pub(crate) by_scope: Vec<Vec<u32>>,
    pub(crate) stack: Vec<u32>,
    pub(crate) active: Vec<Option<f64>>,
    pub(crate) scratch: Vec<Lanes>,
    pub(crate) indices: Vec<u32>,
    pub(crate) nexts: Vec<Lanes>,
    /// Set by a step whose value registers can't hold.
    pub(crate) overflow: bool,
}

impl Program {
    /// A run of the program, with nothing computed yet.
    pub fn run_state(&self) -> Run {
        Run {
            regs: vec![Lanes::scalar(0.0); self.registers as usize],
            stamps: vec![0; self.steps.len()],
            epoch: 0,
            frame_epoch: 0,
            marked: vec![false; self.steps.len()],
            order: Vec::new(),
            by_scope: vec![Vec::new(); self.repeats as usize + 1],
            stack: Vec::new(),
            active: vec![None; self.repeats as usize],
            scratch: Vec::new(),
            indices: Vec::new(),
            nexts: Vec::new(),
            overflow: false,
        }
    }
}

/// An input's value as read, before the reader converts it.
pub(crate) fn read(run: &Run, sources: &[Lanes], input: In) -> Lanes {
    match input.from {
        Operand::Const(value) => value,
        Operand::Reg { reg, component } => {
            let value = run.regs[reg as usize];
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
            Some(_) => run.regs[reg as usize],
            None => Lanes::scalar(0.0),
        },
    }
}

/// Runs a step of the kinds that take a computed value, into `run`.
pub(crate) fn exec_value(run: &mut Run, sources: &[Lanes], kind: &Kind) {
    match kind {
        Kind::Curve(c) => {
            let factor = In::read(run, sources, c.factor, c.factor_ty).first_or_zero();
            let value = In::read(run, sources, c.value, c.value_ty);
            run.regs[c.out as usize] = curve_lanes(&c.points, factor, &value, c.output);
        }
        Kind::Ramp(r) => {
            let stops: Vec<(f64, Lanes)> = r
                .stops
                .iter()
                .map(|s| {
                    let position = In::read(run, sources, s.position, Ty::F32).first_or_zero();
                    (position, In::read(run, sources, s.color, s.color_ty))
                })
                .collect();
            let stops: Vec<(f64, &[f64])> = stops.iter().map(|(p, c)| (*p, c.as_slice())).collect();
            let mut modes = [0.0; 3];
            for (slot, (input, ty)) in modes.iter_mut().zip(&r.modes) {
                *slot = In::read(run, sources, *input, *ty).first_or_zero();
            }
            let factor = In::read(run, sources, r.factor, r.factor_ty).first_or_zero();
            let out = ramp_color(&stops, factor, modes, r.output);
            run.regs[r.out as usize] = Lanes::of(&out);
        }
        Kind::Pick(p) => {
            let selected = In::read(run, sources, p.selector, p.selector_ty).first_or_zero();
            let value = match p.mode {
                PickMode::Match => match_case(p.cases.iter().map(|c| c.value), selected),
                PickMode::Index => index_switch_case(p.cases.len(), selected),
            };
            let value = match p.cases.iter().find(|c| c.value == value) {
                Some(case) => In::read(run, sources, case.input, case.ty),
                None => Lanes::scalar(0.0),
            };
            run.regs[p.out as usize] = value;
        }
        _ => {}
    }
}

trait FirstOrZero {
    fn first_or_zero(self) -> f64;
}

impl FirstOrZero for Lanes {
    fn first_or_zero(self) -> f64 {
        self.as_slice().first().copied().unwrap_or(0.0)
    }
}
