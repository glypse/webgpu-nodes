//! The block tier's executor. A block is `batch` samples. A scalar register
//! holds up to four components for the whole block; a column register holds
//! one f32 per sample. A step over a column runs over all of its samples, so
//! a kernel is applied in one loop per step rather than once per value.

use crate::kernel::Kernel;
use crate::ops::{index_switch_case, match_case};
use crate::program::PickMode;
use crate::value::{LANES, Lanes, Ty};

/// Where a step reads a value from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Arg {
    Const(Lanes),
    Scalar(u32),
    Column(u32),
    /// A frame value, held for the whole block: its index in the frame values given to the block.
    Frame(u32),
}

/// Where a step writes a value to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reg {
    Scalar(u32),
    Column(u32),
}

/// How a run of values reduces to one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reduction {
    /// The root mean square of the column.
    Rms,
    /// The largest magnitude.
    Peak,
    Mean,
    /// The last value.
    Latest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Sine,
    Ramp,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PickCase {
    pub value: i64,
    pub arg: Arg,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Copies the block's sample input `sample` into a column.
    Load { sample: u32, out: u32 },
    /// Applies a kernel. Any column input makes it run over the column, one
    /// sample at a time; its outputs are then columns too.
    Kernel {
        kernel: Kernel,
        ins: Vec<Arg>,
        outs: Vec<Reg>,
    },
    /// Reduces a column to one scalar for the block.
    Reduce {
        input: u32,
        reduction: Reduction,
        out: u32,
    },
    /// Writes `rate` samples a second of a wave, continuing from the samples
    /// it wrote in earlier blocks, into a column.
    Wave {
        shape: Shape,
        frequency: Arg,
        amplitude: Arg,
        rate: f64,
        state: u32,
        out: u32,
    },
    /// Folds a scalar or column into the accumulators of frame output `out`,
    /// which `BlockProgram::take_frame` reduces by `reduction`.
    Hold {
        input: Arg,
        reduction: Reduction,
        state: u32,
        out: u32,
    },
    /// Picks a case by a selector: one case for a scalar selector, or per
    /// sample by masks for a column selector. A column `out` is filled from
    /// the chosen case of each sample.
    Pick {
        mode: PickMode,
        selector: Arg,
        cases: Vec<PickCase>,
        out: Reg,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum StateKind {
    Idle,
    Wave,
    Hold,
}

/// What a state slot holds between blocks, kept until the run is dropped or
/// carried to a program with the same key.
#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Idle,
    Wave { sample: u64 },
    Hold(Accumulator),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Accumulator {
    latest: f64,
    peak: f64,
    sum: f64,
    count: u64,
    /// The frame output given at the last frame that had samples.
    held: f64,
}

impl Accumulator {
    const EMPTY: Self = Self {
        latest: 0.0,
        peak: 0.0,
        sum: 0.0,
        count: 0,
        held: 0.0,
    };

    fn add(&mut self, value: f64) {
        self.latest = value;
        self.peak = self.peak.max(value.abs());
        self.sum += value;
        self.count += 1;
    }
}

/// The frame values a block is given: the samples of each sample input, and
/// each frame value, held for the block.
#[derive(Clone, Copy, Debug)]
pub struct BlockInput<'a> {
    pub samples: &'a [&'a [f32]],
    pub frame: &'a [f64],
}

/// A block program: its steps run once per block over `batch` samples.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockProgram {
    batch: usize,
    steps: Vec<Step>,
    scalars: u32,
    columns: u32,
    frame_outputs: u32,
    /// Each state slot's key: a slot is carried to another program's slot with the same key.
    state_keys: Vec<u64>,
    state_kinds: Vec<StateKind>,
    max_inputs: usize,
    max_cases: usize,
}

/// What a block program keeps between blocks: its registers and state.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockRun {
    scalars: Vec<Lanes>,
    columns: Vec<f64>,
    states: Vec<State>,
    masks: Vec<bool>,
    scratch: Vec<Lanes>,
    indices: Vec<u32>,
    frame_outputs: Vec<f64>,
    batch: usize,
}

impl BlockProgram {
    /// A program of `steps` over blocks of `batch` samples. `state_keys` has
    /// one key per state slot the steps name, by index. Registers are counted
    /// from the steps.
    pub fn new(batch: usize, steps: Vec<Step>, state_keys: Vec<u64>) -> Self {
        let mut scalars = 0;
        let mut columns = 0;
        let mut frame_outputs = 0;
        let mut max_inputs = 1;
        let mut max_cases = 0;
        let mut state_kinds = vec![StateKind::Idle; state_keys.len()];
        let note_arg = |arg: &Arg, scalars: &mut u32, columns: &mut u32| match arg {
            Arg::Scalar(r) => *scalars = (*scalars).max(r + 1),
            Arg::Column(r) => *columns = (*columns).max(r + 1),
            Arg::Const(_) | Arg::Frame(_) => {}
        };
        let note_reg = |reg: &Reg, scalars: &mut u32, columns: &mut u32| match reg {
            Reg::Scalar(r) => *scalars = (*scalars).max(r + 1),
            Reg::Column(r) => *columns = (*columns).max(r + 1),
        };
        for step in &steps {
            match step {
                Step::Load { out, .. } => columns = columns.max(out + 1),
                Step::Kernel { ins, outs, .. } => {
                    max_inputs = max_inputs.max(ins.len());
                    for arg in ins {
                        note_arg(arg, &mut scalars, &mut columns);
                    }
                    for reg in outs {
                        note_reg(reg, &mut scalars, &mut columns);
                    }
                }
                Step::Reduce { input, out, .. } => {
                    columns = columns.max(input + 1);
                    scalars = scalars.max(out + 1);
                }
                Step::Wave {
                    frequency,
                    amplitude,
                    state,
                    out,
                    ..
                } => {
                    note_arg(frequency, &mut scalars, &mut columns);
                    note_arg(amplitude, &mut scalars, &mut columns);
                    columns = columns.max(out + 1);
                    if let Some(kind) = state_kinds.get_mut(*state as usize) {
                        *kind = StateKind::Wave;
                    }
                }
                Step::Hold {
                    input, state, out, ..
                } => {
                    note_arg(input, &mut scalars, &mut columns);
                    frame_outputs = frame_outputs.max(out + 1);
                    if let Some(kind) = state_kinds.get_mut(*state as usize) {
                        *kind = StateKind::Hold;
                    }
                }
                Step::Pick {
                    selector,
                    cases,
                    out,
                    ..
                } => {
                    note_arg(selector, &mut scalars, &mut columns);
                    for case in cases {
                        note_arg(&case.arg, &mut scalars, &mut columns);
                    }
                    note_reg(out, &mut scalars, &mut columns);
                    max_cases = max_cases.max(cases.len());
                }
            }
        }
        Self {
            batch: batch.max(1),
            steps,
            scalars,
            columns,
            frame_outputs,
            state_keys,
            state_kinds,
            max_inputs,
            max_cases,
        }
    }

    pub fn batch(&self) -> usize {
        self.batch
    }

    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// The number of frame outputs `take_frame` fills.
    pub fn frame_outputs(&self) -> usize {
        self.frame_outputs as usize
    }

    /// A run with nothing computed, every state at its start.
    pub fn run_state(&self) -> BlockRun {
        let states = self
            .state_kinds
            .iter()
            .map(|kind| match kind {
                StateKind::Idle => State::Idle,
                StateKind::Wave => State::Wave { sample: 0 },
                StateKind::Hold => State::Hold(Accumulator::EMPTY),
            })
            .collect();
        BlockRun {
            scalars: vec![Lanes::scalar(0.0); self.scalars as usize],
            columns: vec![0.0; self.columns as usize * self.batch],
            states,
            masks: vec![false; self.max_cases * self.batch],
            scratch: vec![Lanes::scalar(0.0); self.max_inputs],
            indices: (0..self.max_inputs as u32).collect(),
            frame_outputs: vec![0.0; self.frame_outputs as usize],
            batch: self.batch,
        }
    }

    /// A run of this program whose states are those of `earlier`, a run of
    /// `previous`, where a slot has the same key in both. Other slots start
    /// at their beginning, so an edit resets what it changed and nothing else.
    pub fn run_state_from(&self, previous: &BlockProgram, earlier: &BlockRun) -> BlockRun {
        let mut run = self.run_state();
        for (slot, key) in self.state_keys.iter().enumerate() {
            let Some(from) = previous.state_keys.iter().position(|k| k == key) else {
                continue;
            };
            if previous.state_kinds[from] == self.state_kinds[slot] {
                run.states[slot] = earlier.states[from];
            }
        }
        run
    }

    /// Runs one block: every step, in order, over the block's samples.
    pub fn run_block(&self, run: &mut BlockRun, input: BlockInput<'_>) {
        let n = self.batch;
        let BlockRun {
            scalars,
            columns,
            states,
            masks,
            scratch,
            indices,
            ..
        } = run;
        for step in &self.steps {
            match step {
                Step::Load { sample, out } => {
                    let source = input.samples.get(*sample as usize).copied().unwrap_or(&[]);
                    let base = *out as usize * n;
                    for (i, slot) in columns[base..base + n].iter_mut().enumerate() {
                        *slot = source.get(i).map_or(0.0, |&x| f64::from(x));
                    }
                }
                Step::Kernel { kernel, ins, outs } => {
                    let count = ins.len();
                    if ins.iter().any(|arg| matches!(arg, Arg::Column(_))) {
                        for i in 0..n {
                            for (slot, arg) in scratch.iter_mut().zip(ins) {
                                *slot = element(arg, i, scalars, columns, input.frame, n);
                            }
                            let mut out = [Lanes::default(); LANES];
                            kernel.apply(
                                &scratch[..count],
                                &indices[..count],
                                Ty::F32,
                                Ty::F32,
                                &mut out,
                            );
                            for (reg, value) in outs.iter().zip(out) {
                                if let Reg::Column(r) = reg {
                                    columns[*r as usize * n + i] = value.v[0];
                                }
                            }
                        }
                    } else {
                        for (slot, arg) in scratch.iter_mut().zip(ins) {
                            *slot = read_scalar(arg, scalars, input.frame);
                        }
                        let mut out = [Lanes::default(); LANES];
                        kernel.apply(
                            &scratch[..count],
                            &indices[..count],
                            Ty::F32,
                            Ty::F32,
                            &mut out,
                        );
                        for (reg, value) in outs.iter().zip(out) {
                            if let Reg::Scalar(r) = reg {
                                scalars[*r as usize] = value;
                            }
                        }
                    }
                }
                Step::Reduce {
                    input: column,
                    reduction,
                    out,
                } => {
                    let base = *column as usize * n;
                    let values = &columns[base..base + n];
                    let count = n as f64;
                    let value = match reduction {
                        Reduction::Rms => {
                            (values.iter().map(|x| x * x).sum::<f64>() / count).sqrt()
                        }
                        Reduction::Peak => values.iter().fold(0.0_f64, |m, x| m.max(x.abs())),
                        Reduction::Mean => values.iter().sum::<f64>() / count,
                        Reduction::Latest => values.last().copied().unwrap_or(0.0),
                    };
                    scalars[*out as usize] = Lanes::scalar(f64::from(value as f32));
                }
                Step::Wave {
                    shape,
                    frequency,
                    amplitude,
                    rate,
                    state,
                    out,
                } => {
                    let frequency = read_scalar(frequency, scalars, input.frame).v[0];
                    let amplitude = read_scalar(amplitude, scalars, input.frame).v[0];
                    let start = match states[*state as usize] {
                        State::Wave { sample } => sample,
                        _ => 0,
                    };
                    let base = *out as usize * n;
                    for (i, slot) in columns[base..base + n].iter_mut().enumerate() {
                        let cycles = frequency * (start + i as u64) as f64 / rate;
                        let phase = cycles - cycles.floor();
                        let shape_value = match shape {
                            Shape::Sine => (std::f64::consts::TAU * phase).sin(),
                            Shape::Ramp => 2.0 * phase - 1.0,
                        };
                        *slot = f64::from((amplitude * shape_value) as f32);
                    }
                    states[*state as usize] = State::Wave {
                        sample: start + n as u64,
                    };
                }
                Step::Hold {
                    input: arg, state, ..
                } => {
                    let mut acc = match states[*state as usize] {
                        State::Hold(acc) => acc,
                        _ => Accumulator::EMPTY,
                    };
                    match arg {
                        Arg::Column(r) => {
                            let base = *r as usize * n;
                            for &x in &columns[base..base + n] {
                                acc.add(x);
                            }
                        }
                        other => acc.add(read_scalar(other, scalars, input.frame).v[0]),
                    }
                    states[*state as usize] = State::Hold(acc);
                }
                Step::Pick {
                    mode,
                    selector,
                    cases,
                    out,
                } => match selector {
                    Arg::Column(sel) => {
                        let sel_base = *sel as usize * n;
                        for i in 0..n {
                            let picked = selected_value(*mode, cases, columns[sel_base + i]);
                            for (k, case) in cases.iter().enumerate() {
                                masks[k * n + i] = case.value == picked;
                            }
                        }
                        if let Reg::Column(o) = out {
                            let base = *o as usize * n;
                            columns[base..base + n].fill(0.0);
                            for (k, case) in cases.iter().enumerate() {
                                for i in 0..n {
                                    if masks[k * n + i] {
                                        let v =
                                            element(&case.arg, i, scalars, columns, input.frame, n);
                                        columns[base + i] = v.v[0];
                                    }
                                }
                            }
                        }
                    }
                    _ => {
                        let chosen = read_scalar(selector, scalars, input.frame).v[0];
                        let value = selected_value(*mode, cases, chosen);
                        let case = cases.iter().find(|c| c.value == value).map(|c| c.arg);
                        match out {
                            Reg::Scalar(o) => {
                                scalars[*o as usize] = case.map_or(Lanes::scalar(0.0), |arg| {
                                    read_scalar(&arg, scalars, input.frame)
                                });
                            }
                            Reg::Column(o) => {
                                let base = *o as usize * n;
                                for i in 0..n {
                                    let v = case.map_or(0.0, |arg| {
                                        element(&arg, i, scalars, columns, input.frame, n).v[0]
                                    });
                                    columns[base + i] = v;
                                }
                            }
                        }
                    }
                },
            }
        }
    }

    /// Reduces what the frame outputs' holds took since the last frame into
    /// the run's frame outputs, and starts their accumulators again. A hold
    /// that took nothing keeps the value it gave last.
    pub fn take_frame(&self, run: &mut BlockRun) {
        for step in &self.steps {
            let Step::Hold {
                reduction,
                state,
                out,
                ..
            } = step
            else {
                continue;
            };
            let slot = &mut run.states[*state as usize];
            let mut acc = match *slot {
                State::Hold(acc) => acc,
                _ => Accumulator::EMPTY,
            };
            let value = if acc.count == 0 {
                acc.held
            } else {
                match reduction {
                    Reduction::Rms | Reduction::Peak => acc.peak,
                    Reduction::Mean => acc.sum / acc.count as f64,
                    Reduction::Latest => acc.latest,
                }
            };
            run.frame_outputs[*out as usize] = value;
            acc.held = value;
            acc.peak = 0.0;
            acc.sum = 0.0;
            acc.count = 0;
            *slot = State::Hold(acc);
        }
    }
}

impl BlockRun {
    /// The block's scalar register `reg`, after a block.
    pub fn scalar(&self, reg: u32) -> Lanes {
        self.scalars[reg as usize]
    }

    /// The block's column register `reg`: one value per sample, after a block.
    pub fn column(&self, reg: u32) -> &[f64] {
        let base = reg as usize * self.batch;
        &self.columns[base..base + self.batch]
    }

    /// Frame output `index`, as the last `take_frame` gave it.
    pub fn frame_output(&self, index: u32) -> f64 {
        self.frame_outputs
            .get(index as usize)
            .copied()
            .unwrap_or(0.0)
    }
}

/// The value a selector picks a case by: Match takes the selector's value, an
/// Index takes the nearest index.
fn selected_value(mode: PickMode, cases: &[PickCase], selector: f64) -> i64 {
    match mode {
        PickMode::Match => match_case(cases.iter().map(|c| c.value), selector),
        PickMode::Index => index_switch_case(cases.len(), selector),
    }
}

fn read_scalar(arg: &Arg, scalars: &[Lanes], frame: &[f64]) -> Lanes {
    match arg {
        Arg::Const(value) => *value,
        Arg::Scalar(r) => scalars[*r as usize],
        Arg::Frame(k) => Lanes::scalar(frame.get(*k as usize).copied().unwrap_or(0.0)),
        Arg::Column(_) => Lanes::scalar(0.0),
    }
}

/// The value of `arg` at sample `i`: a column's sample, or the value of any other.
fn element(
    arg: &Arg,
    i: usize,
    scalars: &[Lanes],
    columns: &[f64],
    frame: &[f64],
    n: usize,
) -> Lanes {
    match arg {
        Arg::Column(r) => Lanes::scalar(columns[*r as usize * n + i]),
        other => read_scalar(other, scalars, frame),
    }
}
