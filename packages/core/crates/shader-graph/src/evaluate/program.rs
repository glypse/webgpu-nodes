//! A compiled evaluation: steps over a file of registers, each holding a value
//! of up to four components. Registers are assigned once, except a loop's
//! state, which its loop writes; constants are in the initial file and never
//! written, so a file is reused from one run to the next as it is.

use std::cell::RefCell;
use std::collections::BTreeMap;

use crate::nodes::cpu::{Kernel, LANES, Lanes};
use crate::nodes::{index_switch_case, match_case};
use crate::passes::{LoopSource, TextureResolution};
use crate::types::{CpuCtx, CpuFn, CpuInputs, NodeData, NodeInputDef, Value, WgslType};

use super::{EvalError, Evaluator};

/// The register the pixel's UV is written to before a run.
pub const UV: u32 = 0;
/// The registers a compute zone's invocation reads: the texel, its local and
/// workgroup ids, its local index, the workgroup and domain sizes.
pub const INVOCATION_TEXEL: u32 = 1;
pub const INVOCATION_LOCAL: u32 = 2;
pub const INVOCATION_WORKGROUP: u32 = 3;
pub const INVOCATION_LOCAL_INDEX: u32 = 4;
pub const INVOCATION_WORKGROUP_SIZE: u32 = 5;
pub const INVOCATION_DOMAIN_SIZE: u32 = 6;
/// The registers reserved before a program's own, each holding the value `run` writes.
pub const RESERVED_REGISTERS: usize = 7;

/// What a run reads besides its registers: the pixel, and the size of the canvas it's drawn to.
#[derive(Clone, Copy)]
pub struct Env {
    pub uv: [f64; 2],
    pub resolution: [f64; 2],
    pub invocation: Invocation,
}

/// The invocation a compute zone's texel is computed by, as its nodes read it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Invocation {
    pub texel: [f64; 2],
    pub local: [f64; 2],
    pub workgroup: [f64; 2],
    pub local_index: f64,
    pub workgroup_size: [f64; 2],
    pub domain: [f64; 2],
}

/// Where a block of steps is: a block's id while compiling, then the range of
/// the flat list its steps take.
#[derive(Clone, Copy, Debug)]
pub enum Body {
    Block(u32),
    Range(u32, u32),
}

impl Body {
    fn range(self) -> (usize, usize) {
        match self {
            Self::Range(start, end) => (start as usize, end as usize),
            Self::Block(_) => (0, 0),
        }
    }
}

pub struct KernelStep {
    pub kernel: Kernel,
    pub ins: Box<[u32]>,
    /// The register of each of the kernel's outputs, `u32::MAX` for one not read.
    pub outs: Box<[u32]>,
    pub output: WgslType,
    pub input: WgslType,
}

/// A node computed by its `cpu` function, with its inputs read from registers.
pub struct GenericStep {
    pub cpu: CpuFn,
    pub data: NodeData,
    pub input_types: BTreeMap<String, WgslType>,
    pub output_types: BTreeMap<String, WgslType>,
    pub output_type: WgslType,
    pub resolved_inputs: Vec<NodeInputDef>,
    pub params: BTreeMap<String, Vec<f64>>,
    pub inputs: Vec<(String, u32)>,
    pub operands: Vec<(String, Vec<u32>)>,
    pub present: Vec<String>,
    pub outs: Vec<(String, u32)>,
}

/// A repeat zone: its body runs once per iteration, reading the state.
pub struct LoopStep {
    pub count: u32,
    pub max: u32,
    pub iteration: u32,
    /// Each item's state register, and the register of its initial value.
    pub init: Vec<(u32, u32)>,
    /// Each item's state register, and the register of its next value.
    pub next: Vec<(u32, u32)>,
    pub body: Body,
}

/// How a Choose picks a case from its selector.
pub enum Pick {
    /// A Match, by its cases' values.
    Match(Vec<i64>),
    /// An Index Switch of this many cases.
    Index(usize),
}

/// A case picked at runtime, of which only the picked one is computed.
pub struct ChooseStep {
    pub selector: u32,
    pub pick: Pick,
    /// Each case's value, block, and the register its block leaves the result in.
    pub cases: Vec<(i64, Body, u32)>,
    pub dst: u32,
    /// The index past the last case's steps, once flattened.
    pub end: u32,
}

pub struct SampleStep {
    pub texture: TextureResolution,
    /// The `uv` input, if linked: else the pixel's.
    pub uv: Option<u32>,
    pub interpolation: u32,
    pub extension: u32,
    pub level: u32,
    pub alpha: bool,
    pub dst: u32,
}

pub struct LoadStep {
    pub texture: TextureResolution,
    pub level: u32,
    pub texel: u32,
    pub ty: WgslType,
    pub dst: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SizeOutput {
    Size,
    Texel,
    Levels,
}

pub struct SizeStep {
    pub texture: TextureResolution,
    pub level: u32,
    pub output: SizeOutput,
    pub dst: u32,
}

pub enum Step {
    Kernel(Box<KernelStep>),
    Convert {
        src: u32,
        from: WgslType,
        to: WgslType,
        dst: u32,
    },
    Coerce {
        src: u32,
        ty: WgslType,
        dst: u32,
    },
    Copy {
        src: u32,
        dst: u32,
    },
    Gamut {
        src: u32,
        space: graph_math::color::ColorSpace,
        dst: u32,
    },
    Generic(Box<GenericStep>),
    Loop(Box<LoopStep>),
    Choose(Box<ChooseStep>),
    /// Reports an error when run: what the evaluation reached can't be evaluated.
    Fail(String),
    /// A texture as the colour it shows at the pixel.
    TextureColor {
        texture: Box<TextureResolution>,
        ty: WgslType,
        dst: u32,
    },
    Sample(Box<SampleStep>),
    Load(Box<LoadStep>),
    Size(Box<SizeStep>),
    /// The iteration of the Repeat Passes loop around what's computed.
    LoopIteration {
        loop_id: String,
        zone: String,
        dst: u32,
    },
    /// An item of a Repeat Passes boundary, at the pixel.
    LoopItem {
        read: Box<LoopSource>,
        ty: WgslType,
        dst: u32,
    },
    /// A Workgroup Share's write: the value of `src` at the invocation's local index of `array`.
    Share {
        src: u32,
        array: u32,
    },
    /// A Workgroup Read: the element of `array` at `index`, clamped to its length.
    Read {
        array: u32,
        index: u32,
        dst: u32,
    },
}

pub struct Program {
    pub steps: Vec<Step>,
    /// The registers as a run starts: constants, and zeros.
    pub init: Vec<Lanes>,
    pub result: u32,
    /// The type of the output computed, if it's a node's output that has one.
    pub result_type: Option<WgslType>,
    /// The workgroup arrays its shares write, one element per invocation of the workgroup.
    pub arrays: usize,
    /// Register files of finished runs, reused.
    pool: RefCell<Vec<Vec<Lanes>>>,
}

impl Program {
    pub fn new(
        steps: Vec<Step>,
        init: Vec<Lanes>,
        result: u32,
        result_type: Option<WgslType>,
        arrays: usize,
    ) -> Self {
        Self {
            steps,
            init,
            result,
            result_type,
            arrays,
            pool: RefCell::default(),
        }
    }

    pub fn run(&self, ev: &Evaluator<'_>, env: Env) -> Lanes {
        let mut regs = self
            .pool
            .borrow_mut()
            .pop()
            .unwrap_or_else(|| self.init.clone());
        set_reserved(&mut regs, &env);
        let mut files = [regs];
        self.exec_group(
            0,
            self.steps.len(),
            &mut files,
            &[0],
            &mut [],
            ev,
            std::slice::from_ref(&env),
        );
        let [regs] = files;
        let value = regs[self.result as usize];
        self.pool.borrow_mut().push(regs);
        value
    }

    /// The value of each invocation of one workgroup, run in lockstep: every
    /// invocation runs a step before any runs the next, so a Workgroup Share's
    /// writes are all in place before a Workgroup Read after it, as the barriers
    /// around the write make them on the GPU. `envs` holds every invocation.
    pub fn run_group(&self, ev: &Evaluator<'_>, envs: &[Env]) -> Vec<Lanes> {
        let mut files: Vec<Vec<Lanes>> = envs
            .iter()
            .map(|env| {
                let mut regs = self.init.clone();
                set_reserved(&mut regs, env);
                regs
            })
            .collect();
        let mut arrays = vec![vec![Lanes::default(); envs.len()]; self.arrays];
        let active: Vec<usize> = (0..envs.len()).collect();
        self.exec_group(
            0,
            self.steps.len(),
            &mut files,
            &active,
            &mut arrays,
            ev,
            envs,
        );
        files
            .iter()
            .map(|regs| regs[self.result as usize])
            .collect()
    }

    /// Runs steps `from..to` for the invocations `active`, each with its own
    /// register file. A loop or case runs its body for the invocations that
    /// take it, so divergent invocations keep their own state.
    #[allow(clippy::too_many_arguments)]
    fn exec_group(
        &self,
        from: usize,
        to: usize,
        files: &mut [Vec<Lanes>],
        active: &[usize],
        arrays: &mut [Vec<Lanes>],
        ev: &Evaluator<'_>,
        envs: &[Env],
    ) {
        let mut i = from;
        while i < to {
            match &self.steps[i] {
                Step::Loop(l) => {
                    let (start, end) = l.body.range();
                    for &k in active {
                        for &(state, init) in &l.init {
                            files[k][state as usize] = files[k][init as usize];
                        }
                    }
                    let count_of = |regs: &[Lanes]| {
                        let wanted = regs[l.count as usize]
                            .as_slice()
                            .first()
                            .copied()
                            .unwrap_or(0.0);
                        wanted.trunc().max(0.0).min(f64::from(l.max)) as usize
                    };
                    let counts: Vec<(usize, usize)> =
                        active.iter().map(|&k| (k, count_of(&files[k]))).collect();
                    let most = counts.iter().map(|c| c.1).max().unwrap_or(0);
                    for iteration in 0..most {
                        let taking: Vec<usize> = counts
                            .iter()
                            .filter(|(_, n)| *n > iteration)
                            .map(|(k, _)| *k)
                            .collect();
                        for &k in &taking {
                            files[k][l.iteration as usize] = Lanes::scalar(iteration as f64);
                        }
                        self.exec_group(start, end, files, &taking, arrays, ev, envs);
                        for &k in &taking {
                            for &(state, next) in &l.next {
                                files[k][state as usize] = files[k][next as usize];
                            }
                        }
                    }
                    i = end;
                    continue;
                }
                Step::Choose(c) => {
                    let mut arms: Vec<(i64, Vec<usize>)> = Vec::new();
                    for &k in active {
                        let selector = files[k][c.selector as usize]
                            .as_slice()
                            .first()
                            .copied()
                            .unwrap_or(0.0);
                        let value = match &c.pick {
                            Pick::Match(cases) => match_case(cases.iter().copied(), selector),
                            Pick::Index(count) => index_switch_case(*count, selector),
                        };
                        match arms.iter_mut().find(|(v, _)| *v == value) {
                            Some((_, taking)) => taking.push(k),
                            None => arms.push((value, vec![k])),
                        }
                    }
                    for (value, taking) in &arms {
                        let Some((_, body, result)) = c.cases.iter().find(|(v, ..)| v == value)
                        else {
                            continue;
                        };
                        let (start, end) = body.range();
                        self.exec_group(start, end, files, taking, arrays, ev, envs);
                        for &k in taking {
                            files[k][c.dst as usize] = files[k][*result as usize];
                        }
                    }
                    i = c.end as usize;
                    continue;
                }
                step => {
                    for &k in active {
                        step_one(step, &mut files[k], arrays, ev, &envs[k]);
                    }
                }
            }
            i += 1;
        }
    }
}

/// The registers a run's reserved ones hold before its steps: the pixel and the invocation.
fn set_reserved(regs: &mut [Lanes], env: &Env) {
    regs[UV as usize] = Lanes::of(&env.uv);
    let inv = &env.invocation;
    regs[INVOCATION_TEXEL as usize] = Lanes::of(&inv.texel);
    regs[INVOCATION_LOCAL as usize] = Lanes::of(&inv.local);
    regs[INVOCATION_WORKGROUP as usize] = Lanes::of(&inv.workgroup);
    regs[INVOCATION_LOCAL_INDEX as usize] = Lanes::scalar(inv.local_index);
    regs[INVOCATION_WORKGROUP_SIZE as usize] = Lanes::of(&inv.workgroup_size);
    regs[INVOCATION_DOMAIN_SIZE as usize] = Lanes::of(&inv.domain);
}

/// Runs a step that is not a loop or a case, for one invocation.
fn step_one(
    step: &Step,
    regs: &mut [Lanes],
    arrays: &mut [Vec<Lanes>],
    ev: &Evaluator<'_>,
    env: &Env,
) {
    match step {
        Step::Kernel(k) => {
            let mut out = [Lanes::default(); LANES];
            k.kernel
                .apply(regs, &k.ins, k.output.into(), k.input.into(), &mut out);
            for (&dst, value) in k.outs.iter().zip(out) {
                if dst != u32::MAX {
                    regs[dst as usize] = value;
                }
            }
        }
        Step::Convert { src, from, to, dst } => {
            regs[*dst as usize] = regs[*src as usize].convert((*from).into(), (*to).into());
        }
        Step::Coerce { src, ty, dst } => {
            regs[*dst as usize] = regs[*src as usize].coerce((*ty).into());
        }
        Step::Copy { src, dst } => regs[*dst as usize] = regs[*src as usize],
        Step::Gamut { src, space, dst } => {
            regs[*dst as usize] = gamut_clip(regs[*src as usize], *space);
        }
        Step::Generic(g) => run_generic(g, regs),
        Step::Loop(_) | Step::Choose(_) => unreachable!("control steps run in exec_group"),
        Step::Share { src, array } => {
            let index = component(&regs[INVOCATION_LOCAL_INDEX as usize], 0) as usize;
            if let Some(cell) = arrays[*array as usize].get_mut(index) {
                *cell = regs[*src as usize];
            }
        }
        Step::Read { array, index, dst } => {
            let elements = &arrays[*array as usize];
            let wanted = component(&regs[*index as usize], 0).max(0.0) as usize;
            let last = elements.len().saturating_sub(1);
            regs[*dst as usize] = elements.get(wanted.min(last)).copied().unwrap_or_default();
        }
        Step::Fail(message) => ev.record(EvalError(message.clone())),
        Step::TextureColor { texture, ty, dst } => {
            regs[*dst as usize] = Lanes::of(&ev.texture_color(texture, env, *ty));
        }
        Step::Sample(s) => {
            let first = |r: u32| regs[r as usize].as_slice().first().copied().unwrap_or(0.0);
            let uv = s.uv.map_or(env.uv, |r| {
                let v = regs[r as usize];
                [component(&v, 0), component(&v, 1)]
            });
            let value = ev.or_fail(
                ev.sample_node(
                    &s.texture,
                    env,
                    uv,
                    first(s.interpolation) as i64,
                    first(s.extension) as i64,
                    first(s.level),
                ),
                vec![0.0; 4],
            );
            regs[s.dst as usize] = if s.alpha {
                Lanes::scalar(value.get(3).copied().unwrap_or(0.0))
            } else {
                Lanes::of(&value)
            };
        }
        Step::Load(l) => {
            let level = regs[l.level as usize]
                .as_slice()
                .first()
                .copied()
                .unwrap_or(0.0);
            let texel = regs[l.texel as usize];
            let value = ev.or_fail(
                ev.load_texel_node(&l.texture, env, level, texel.as_slice(), l.ty),
                vec![0.0; 4],
            );
            regs[l.dst as usize] = Lanes::of(&value);
        }
        Step::Size(s) => {
            let level = regs[s.level as usize]
                .as_slice()
                .first()
                .copied()
                .unwrap_or(0.0);
            let value = ev.or_fail(
                ev.texture_size_node(&s.texture, env, s.output, level),
                vec![0.0],
            );
            regs[s.dst as usize] = Lanes::of(&value);
        }
        Step::LoopIteration { loop_id, zone, dst } => {
            let value = ev.or_fail(ev.loop_iteration(loop_id, zone), vec![0.0]);
            regs[*dst as usize] = Lanes::of(&value);
        }
        Step::LoopItem { read, ty, dst } => {
            let value = ev.or_fail(ev.loop_item(read, env, *ty), vec![0.0]);
            regs[*dst as usize] = Lanes::of(&value);
        }
    }
}

/// Component `i`, zero when it has none.
fn component(value: &Lanes, i: usize) -> f64 {
    if i < value.n { value.v[i] } else { 0.0 }
}

/// Display Gamut Clip of a colour.
pub fn gamut_clip(c: Lanes, space: graph_math::color::ColorSpace) -> Lanes {
    let at = |i: usize| component(&c, i);
    let clipped =
        graph_math::color::clip_to_gamut(graph_math::color::Rgb::new(at(0), at(1), at(2)), space);
    Lanes {
        v: [clipped.r, clipped.g, clipped.b, 0.0],
        n: 3,
    }
}

struct GenericInputs<'a> {
    step: &'a GenericStep,
    regs: &'a [Lanes],
}

impl CpuInputs for GenericInputs<'_> {
    fn input(&self, id: &str) -> Value {
        match self.step.inputs.iter().find(|(i, _)| i == id) {
            Some((_, reg)) => self.regs[*reg as usize].to_vec(),
            // Not read while compiling: the inputs a node reads don't depend on their values.
            None => vec![0.0; self.step.input_types.get(id).map_or(1, |t| t.components())],
        }
    }

    fn operands(&self, id: &str) -> Vec<Value> {
        self.step
            .operands
            .iter()
            .find(|(i, _)| i == id)
            .map(|(_, regs)| {
                regs.iter()
                    .map(|r| self.regs[*r as usize].to_vec())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn is_present(&self, id: &str) -> bool {
        self.step.present.iter().any(|p| p == id)
    }
}

pub fn run_generic(step: &GenericStep, regs: &mut [Lanes]) {
    let outputs = {
        let inputs = GenericInputs { step, regs };
        (step.cpu)(&CpuCtx {
            inputs: &inputs,
            input_types: &step.input_types,
            output_types: &step.output_types,
            output_type: step.output_type,
            resolved_inputs: &step.resolved_inputs,
            data: &step.data,
            params: &step.params,
        })
    };
    for (id, dst) in &step.outs {
        regs[*dst as usize] = outputs
            .get(id)
            .map_or_else(|| Lanes::scalar(0.0), |v| Lanes::of(v));
    }
}
