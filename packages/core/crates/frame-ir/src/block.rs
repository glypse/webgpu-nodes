//! The block tier's executor. A block is `batch` samples. A scalar register
//! holds up to four components for the whole block; a column register holds
//! one f64 per element: a sample for a sample column, a bin for a spectrum,
//! a band for a band column. A step over a column runs over all of its
//! elements in one loop.

use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

use crate::kernel::Kernel;
use crate::ops::{index_switch_case, match_case};
use crate::program::PickMode;
use crate::value::{LANES, Lanes, Ty};

/// Where a step reads a value from.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Arg {
    Const(Lanes),
    Scalar(u32),
    Column(u32),
    /// A frame value, held for the whole block: its index in the frame values given to the block.
    Frame(u32),
}

/// Where a step writes a value to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Reg {
    Scalar(u32),
    Column(u32),
}

/// How a run of values reduces to one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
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
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Shape {
    Sine,
    Ramp,
}

/// How a spectrum's magnitudes, or a band's, are written: linear, or decibels
/// as `20 log10` of the magnitude, floored at [`MIN_MAGNITUDE`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Scale {
    Linear,
    Decibels,
}

/// Where a band's edges fall: evenly on a logarithm of frequency, or on the mel scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Spacing {
    Log,
    Mel,
}

/// A magnitude a decibel value is floored at, so silence has a finite level.
pub const MIN_MAGNITUDE: f64 = 1e-6;

/// Below this flux an onset is never reported, whatever the threshold.
const FLUX_FLOOR: f64 = 1e-9;

/// The time constant of the running mean an onset's flux is compared with.
const ONSET_HISTORY_SECONDS: f64 = 1.0;

/// The lowest frequency a band starts at.
const LOWEST_BAND_HZ: f64 = 20.0;

impl Scale {
    fn decode(self, x: f64) -> f64 {
        match self {
            Self::Linear => x,
            Self::Decibels => 10f64.powf(x / 20.0),
        }
    }

    fn encode(self, magnitude: f64) -> f64 {
        match self {
            Self::Linear => magnitude,
            Self::Decibels => 20.0 * magnitude.max(MIN_MAGNITUDE).log10(),
        }
    }
}

/// The band edges of a spectrum of `window`-sample windows at `rate`: for each
/// band, the first and end bin it covers. A band no bin's centre falls in
/// takes the bin nearest its middle, so every band has at least one bin.
pub fn band_ranges(count: usize, spacing: Spacing, window: usize, rate: f64) -> Vec<(u32, u32)> {
    let bins = window / 2;
    let highest = rate / 2.0;
    let edge = |i: usize| {
        let t = i as f64 / count as f64;
        match spacing {
            Spacing::Log => LOWEST_BAND_HZ * (highest / LOWEST_BAND_HZ).powf(t),
            Spacing::Mel => {
                let (low, high) = (mel(LOWEST_BAND_HZ), mel(highest));
                mel_to_hz(low + t * (high - low))
            }
        }
    };
    let bin_hz = |k: usize| k as f64 * rate / window as f64;
    (0..count)
        .map(|i| {
            let (low, high) = (edge(i), edge(i + 1));
            let inside: Vec<usize> = (1..bins)
                .filter(|&k| (low..high).contains(&bin_hz(k)))
                .collect();
            match (inside.first(), inside.last()) {
                (Some(&first), Some(&last)) => (first as u32, last as u32 + 1),
                _ => {
                    let middle = (low + high) / 2.0;
                    let nearest = (1..bins.max(2))
                        .min_by(|&a, &b| {
                            (bin_hz(a) - middle)
                                .abs()
                                .total_cmp(&(bin_hz(b) - middle).abs())
                        })
                        .unwrap_or(1);
                    (nearest as u32, nearest as u32 + 1)
                }
            }
        })
        .collect()
}

fn mel(hz: f64) -> f64 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

fn mel_to_hz(m: f64) -> f64 {
    700.0 * (10f64.powf(m / 2595.0) - 1.0)
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PickCase {
    pub value: i64,
    pub arg: Arg,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Step {
    /// Copies the block's sample input `sample` into a column.
    Load { sample: u32, out: u32 },
    /// Applies a kernel. Any column input makes it run over the column, one
    /// element at a time; its outputs are then columns too, of the same length.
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
    Hold {
        input: Arg,
        reduction: Reduction,
        state: u32,
        out: u32,
    },
    Pick {
        mode: PickMode,
        selector: Arg,
        cases: Vec<PickCase>,
        out: Reg,
    },
    /// The magnitudes of the Hann-windowed spectrum of the last `window`
    /// samples, `window / 2` bins, bin `k` at `k * rate / window`. The
    /// window ends at the block's last sample, so a block's spectrum never
    /// sees the future.
    Spectrum {
        input: u32,
        window: u32,
        scale: Scale,
        state: u32,
        out: u32,
    },
    /// The power mean of a spectrum's magnitudes over each band's bins, as
    /// `ranges` gives them (see [`band_ranges`]).
    Bands {
        input: u32,
        ranges: Vec<(u32, u32)>,
        scale: Scale,
        out: u32,
    },
    /// A one-pole follower of a value (or of its magnitude when `rectify`),
    /// moving towards each new value with the `attack` time constant when
    /// rising and the `release` one when falling. Time constants are seconds.
    Follow {
        input: Arg,
        attack: f64,
        release: f64,
        rectify: bool,
        rate: f64,
        state: u32,
        out: Reg,
    },
    /// The spectral flux of a spectrum (the sum of its rises from the last
    /// block) against a running mean of the flux. Writes the flux and a
    /// trigger, 1 where the flux is `threshold` times its mean, and at most
    /// once per `refractory` seconds.
    Onset {
        input: u32,
        threshold: f64,
        refractory: f64,
        scale: Scale,
        rate: f64,
        state: u32,
        flux: u32,
        trigger: u32,
    },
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
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BlockProgram {
    batch: usize,
    steps: Vec<Step>,
    scalars: u32,
    /// Where each column register starts in a run, and how long it is.
    column_spans: Vec<(usize, usize)>,
    column_total: usize,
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
    spans: Vec<(usize, usize)>,
    states: Vec<State>,
    masks: Vec<bool>,
    scratch: Vec<Lanes>,
    indices: Vec<u32>,
    frame_outputs: Vec<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
enum StateKind {
    Idle,
    Wave,
    Hold,
    Follow,
    Ring { window: usize },
    Flux { bins: usize },
}

/// What a state slot holds between blocks, kept until the run is dropped or
/// carried to a program with the same key.
#[derive(Clone, Debug, PartialEq)]
enum State {
    Idle,
    Wave { sample: u64 },
    Hold(Accumulator),
    Follow(f64),
    Ring(Ring),
    Flux(Flux),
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

/// The last `window` samples, a circular buffer, with the FFT that windows
/// them. Every buffer is allocated when the run is made, not per block.
#[derive(Clone, Debug, PartialEq)]
struct Ring {
    samples: Vec<f64>,
    /// The oldest sample: the next one written replaces it.
    head: usize,
    hann: Vec<f64>,
    /// `2 / sum(hann)`: a sine of amplitude A at a bin's centre has magnitude A there.
    gain: f64,
    plan: Plan,
    input: Vec<f64>,
    spectrum: Vec<Complex<f64>>,
    scratch: Vec<Complex<f64>>,
}

/// A forward real FFT plan. The plan's length is its identity, so a run's
/// state compares by its window.
#[derive(Clone)]
struct Plan(Arc<dyn RealToComplex<f64>>);

impl std::fmt::Debug for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Plan({})", self.0.len())
    }
}

impl PartialEq for Plan {
    fn eq(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
    }
}

impl Ring {
    fn new(window: usize) -> Self {
        let plan = RealFftPlanner::<f64>::new().plan_fft_forward(window);
        let hann: Vec<f64> = (0..window)
            .map(|n| 0.5 - 0.5 * (std::f64::consts::TAU * n as f64 / window as f64).cos())
            .collect();
        let sum: f64 = hann.iter().sum();
        let scratch = vec![Complex::new(0.0, 0.0); plan.get_scratch_len()];
        Self {
            samples: vec![0.0; window],
            head: 0,
            hann,
            gain: 2.0 / sum,
            plan: Plan(plan),
            input: vec![0.0; window],
            spectrum: vec![Complex::new(0.0, 0.0); window / 2 + 1],
            scratch,
        }
    }

    fn push(&mut self, x: f64) {
        self.samples[self.head] = x;
        self.head = (self.head + 1) % self.samples.len();
    }

    /// The windowed spectrum of the samples held, written as `out`'s bins.
    fn magnitudes(&mut self, scale: Scale, out: &mut [f64]) {
        let window = self.samples.len();
        for (n, slot) in self.input.iter_mut().enumerate() {
            *slot = self.samples[(self.head + n) % window] * self.hann[n];
        }
        // The buffers are sized by the plan, so the transform can't reject them.
        let _ = self.plan.0.process_with_scratch(
            &mut self.input,
            &mut self.spectrum,
            &mut self.scratch,
        );
        for (bin, slot) in out.iter_mut().enumerate() {
            *slot = scale.encode(self.gain * self.spectrum[bin].norm());
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Flux {
    previous: Vec<f64>,
    mean: f64,
    cooldown: u32,
}

impl BlockProgram {
    /// A program of `steps` over blocks of `batch` samples. `state_keys` has
    /// one key per state slot the steps name, by index. Registers are counted
    /// from the steps, and each column's length from what writes it.
    pub fn new(batch: usize, steps: Vec<Step>, state_keys: Vec<u64>) -> Self {
        let batch = batch.max(1);
        let mut scalars = 0;
        let mut frame_outputs = 0;
        let mut max_inputs = 1;
        let mut max_cases = 0;
        let mut lens: Vec<usize> = Vec::new();
        let mut state_kinds = vec![StateKind::Idle; state_keys.len()];
        let mut set_kind = |state: u32, kind: StateKind| {
            if let Some(slot) = state_kinds.get_mut(state as usize) {
                *slot = kind;
            }
        };
        let len_of = |lens: &[usize], r: u32| lens.get(r as usize).copied().unwrap_or(batch);
        let set_len = |lens: &mut Vec<usize>, r: u32, len: usize| {
            let r = r as usize;
            if lens.len() <= r {
                lens.resize(r + 1, batch);
            }
            lens[r] = len;
        };
        let arg_len = |lens: &[usize], arg: &Arg| match arg {
            Arg::Column(r) => Some(len_of(lens, *r)),
            _ => None,
        };
        for step in &steps {
            match step {
                Step::Load { out, .. } | Step::Wave { out, .. } => {
                    set_len(&mut lens, *out, batch);
                }
                Step::Kernel { ins, outs, .. } => {
                    max_inputs = max_inputs.max(ins.len());
                    let len = ins
                        .iter()
                        .find_map(|arg| arg_len(&lens, arg))
                        .unwrap_or(batch);
                    for reg in outs {
                        match reg {
                            Reg::Scalar(r) => scalars = scalars.max(r + 1),
                            Reg::Column(r) => set_len(&mut lens, *r, len),
                        }
                    }
                }
                Step::Reduce { out, .. } => scalars = scalars.max(out + 1),
                Step::Hold { out, state, .. } => {
                    frame_outputs = frame_outputs.max(out + 1);
                    set_kind(*state, StateKind::Hold);
                }
                Step::Pick { cases, out, .. } => {
                    max_cases = max_cases.max(cases.len());
                    let len = cases
                        .iter()
                        .find_map(|case| arg_len(&lens, &case.arg))
                        .unwrap_or(batch);
                    match out {
                        Reg::Scalar(r) => scalars = scalars.max(r + 1),
                        Reg::Column(r) => set_len(&mut lens, *r, len),
                    }
                }
                Step::Spectrum {
                    window, state, out, ..
                } => {
                    set_len(&mut lens, *out, *window as usize / 2);
                    set_kind(
                        *state,
                        StateKind::Ring {
                            window: *window as usize,
                        },
                    );
                }
                Step::Bands { ranges, out, .. } => set_len(&mut lens, *out, ranges.len()),
                Step::Follow {
                    input, state, out, ..
                } => {
                    let len = arg_len(&lens, input).unwrap_or(batch);
                    match out {
                        Reg::Scalar(r) => scalars = scalars.max(r + 1),
                        Reg::Column(r) => set_len(&mut lens, *r, len),
                    }
                    set_kind(*state, StateKind::Follow);
                }
                Step::Onset {
                    input,
                    state,
                    flux,
                    trigger,
                    ..
                } => {
                    scalars = scalars.max(flux + 1).max(trigger + 1);
                    let bins = len_of(&lens, *input);
                    set_kind(*state, StateKind::Flux { bins });
                }
            }
            if let Step::Wave { state, .. } = step {
                set_kind(*state, StateKind::Wave);
            }
        }
        let mut column_spans = Vec::with_capacity(lens.len());
        let mut total = 0;
        for &len in &lens {
            column_spans.push((total, len));
            total += len;
        }
        Self {
            batch,
            steps,
            scalars,
            column_spans,
            column_total: total,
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

    /// The length of column register `reg`.
    pub fn column_len(&self, reg: u32) -> usize {
        self.column_spans.get(reg as usize).map_or(0, |span| span.1)
    }

    /// A run with nothing computed, every state at its start.
    pub fn run_state(&self) -> BlockRun {
        let states = self
            .state_kinds
            .iter()
            .map(|kind| match *kind {
                StateKind::Idle => State::Idle,
                StateKind::Wave => State::Wave { sample: 0 },
                StateKind::Hold => State::Hold(Accumulator::EMPTY),
                StateKind::Follow => State::Follow(0.0),
                StateKind::Ring { window } => State::Ring(Ring::new(window)),
                StateKind::Flux { bins } => State::Flux(Flux {
                    previous: vec![0.0; bins],
                    mean: 0.0,
                    cooldown: 0,
                }),
            })
            .collect();
        let max_len = self.column_spans.iter().map(|s| s.1).max().unwrap_or(0);
        BlockRun {
            scalars: vec![Lanes::scalar(0.0); self.scalars as usize],
            columns: vec![0.0; self.column_total],
            spans: self.column_spans.clone(),
            states,
            masks: vec![false; self.max_cases * max_len],
            scratch: vec![Lanes::scalar(0.0); self.max_inputs],
            indices: (0..self.max_inputs as u32).collect(),
            frame_outputs: vec![0.0; self.frame_outputs as usize],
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
                run.states[slot] = earlier.states[from].clone();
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
            spans,
            states,
            masks,
            scratch,
            indices,
            ..
        } = run;
        let spans: &[(usize, usize)] = spans;
        for step in &self.steps {
            match step {
                Step::Load { sample, out } => {
                    let source = input.samples.get(*sample as usize).copied().unwrap_or(&[]);
                    let (base, _) = spans[*out as usize];
                    for (i, slot) in columns[base..base + n].iter_mut().enumerate() {
                        *slot = source.get(i).map_or(0.0, |&x| f64::from(x));
                    }
                }
                Step::Kernel { kernel, ins, outs } => {
                    let count = ins.len();
                    if let Some(len) = ins
                        .iter()
                        .find_map(|arg| column_of(arg, spans).map(|c| c.1))
                    {
                        for i in 0..len {
                            for (slot, arg) in scratch.iter_mut().zip(ins) {
                                *slot = element(arg, i, scalars, columns, spans, input.frame);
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
                                    let (base, _) = spans[*r as usize];
                                    columns[base + i] = value.v[0];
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
                    let (base, len) = spans[*column as usize];
                    let values = &columns[base..base + len];
                    let count = len as f64;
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
                    let (base, _) = spans[*out as usize];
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
                    let mut acc = match &states[*state as usize] {
                        State::Hold(acc) => *acc,
                        _ => Accumulator::EMPTY,
                    };
                    match column_of(arg, spans) {
                        Some((base, len)) => {
                            for &x in &columns[base..base + len] {
                                acc.add(x);
                            }
                        }
                        None => acc.add(read_scalar(arg, scalars, input.frame).v[0]),
                    }
                    states[*state as usize] = State::Hold(acc);
                }
                Step::Pick {
                    mode,
                    selector,
                    cases,
                    out,
                } => match column_of(selector, spans) {
                    Some((sel_base, len)) => {
                        for i in 0..len {
                            let picked = selected_value(*mode, cases, columns[sel_base + i]);
                            for (k, case) in cases.iter().enumerate() {
                                masks[k * len + i] = case.value == picked;
                            }
                        }
                        if let Reg::Column(o) = out {
                            let (base, _) = spans[*o as usize];
                            columns[base..base + len].fill(0.0);
                            for (k, case) in cases.iter().enumerate() {
                                for i in 0..len {
                                    if masks[k * len + i] {
                                        let v = element(
                                            &case.arg,
                                            i,
                                            scalars,
                                            columns,
                                            spans,
                                            input.frame,
                                        );
                                        columns[base + i] = v.v[0];
                                    }
                                }
                            }
                        }
                    }
                    None => {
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
                                let (base, len) = spans[*o as usize];
                                for i in 0..len {
                                    let v = case.map_or(0.0, |arg| {
                                        element(&arg, i, scalars, columns, spans, input.frame).v[0]
                                    });
                                    columns[base + i] = v;
                                }
                            }
                        }
                    }
                },
                Step::Spectrum {
                    input: samples,
                    scale,
                    state,
                    out,
                    ..
                } => {
                    let State::Ring(ring) = &mut states[*state as usize] else {
                        continue;
                    };
                    let (base, len) = spans[*samples as usize];
                    for &x in &columns[base..base + len] {
                        ring.push(x);
                    }
                    let (out_base, out_len) = spans[*out as usize];
                    ring.magnitudes(*scale, &mut columns[out_base..out_base + out_len]);
                }
                Step::Bands {
                    input: spectrum,
                    ranges,
                    scale,
                    out,
                } => {
                    let (base, _) = spans[*spectrum as usize];
                    let (out_base, _) = spans[*out as usize];
                    for (b, &(first, end)) in ranges.iter().enumerate() {
                        let (first, end) = (base + first as usize, base + end as usize);
                        let power: f64 = columns[first..end]
                            .iter()
                            .map(|&x| scale.decode(x).powi(2))
                            .sum();
                        let mean = (power / (end - first) as f64).sqrt();
                        columns[out_base + b] = scale.encode(mean);
                    }
                }
                Step::Follow {
                    input: arg,
                    attack,
                    release,
                    rectify,
                    rate,
                    state,
                    out,
                } => {
                    let mut y = match states[*state as usize] {
                        State::Follow(y) => y,
                        _ => 0.0,
                    };
                    let mut follow = |x: f64, samples: f64| {
                        let x = if *rectify { x.abs() } else { x };
                        let seconds = if x > y { *attack } else { *release };
                        y += coefficient(seconds, samples, *rate) * (x - y);
                        y
                    };
                    match (column_of(arg, spans), out) {
                        (Some((src, len)), Reg::Column(o)) => {
                            let (dst, _) = spans[*o as usize];
                            for i in 0..len {
                                columns[dst + i] = follow(columns[src + i], 1.0);
                            }
                        }
                        _ => {
                            let x = read_scalar(arg, scalars, input.frame).v[0];
                            let value = follow(x, n as f64);
                            match out {
                                Reg::Scalar(o) => scalars[*o as usize] = Lanes::scalar(value),
                                Reg::Column(o) => {
                                    let (dst, len) = spans[*o as usize];
                                    columns[dst..dst + len].fill(value);
                                }
                            }
                        }
                    }
                    states[*state as usize] = State::Follow(y);
                }
                Step::Onset {
                    input: spectrum,
                    threshold,
                    refractory,
                    scale,
                    rate,
                    state,
                    flux,
                    trigger,
                } => {
                    let State::Flux(previous) = &mut states[*state as usize] else {
                        continue;
                    };
                    let (base, len) = spans[*spectrum as usize];
                    let mut rise = 0.0;
                    for (k, &x) in columns[base..base + len].iter().enumerate() {
                        let magnitude = scale.decode(x);
                        rise += (magnitude - previous.previous[k]).max(0.0);
                        previous.previous[k] = magnitude;
                    }
                    let fires = previous.cooldown == 0
                        && rise > FLUX_FLOOR
                        && rise > threshold * previous.mean;
                    previous.cooldown = if fires {
                        (refractory * rate / n as f64).ceil() as u32
                    } else {
                        previous.cooldown.saturating_sub(1)
                    };
                    previous.mean += coefficient(ONSET_HISTORY_SECONDS, n as f64, *rate)
                        * (rise - previous.mean);
                    scalars[*flux as usize] = Lanes::scalar(rise);
                    scalars[*trigger as usize] = Lanes::scalar(if fires { 1.0 } else { 0.0 });
                }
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

/// What a Hold took over one block: its last value, its largest magnitude, and
/// the sum and count of its values.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HoldStats {
    pub latest: f64,
    pub peak: f64,
    pub sum: f64,
    pub count: u64,
}

impl BlockProgram {
    /// The reduction of each frame output, by its index.
    pub fn frame_reductions(&self) -> Vec<Reduction> {
        let mut reductions = vec![Reduction::Latest; self.frame_outputs as usize];
        for step in &self.steps {
            if let Step::Hold { reduction, out, .. } = step {
                reductions[*out as usize] = *reduction;
            }
        }
        reductions
    }

    /// What each frame output's hold took in the block just run, by index into
    /// `out`, which is resized to the frame outputs. Starts the holds again.
    pub fn take_block_holds(&self, run: &mut BlockRun, out: &mut Vec<HoldStats>) {
        out.clear();
        out.resize(self.frame_outputs as usize, HoldStats::default());
        for step in &self.steps {
            let Step::Hold {
                state, out: index, ..
            } = step
            else {
                continue;
            };
            let slot = &mut run.states[*state as usize];
            let acc = match *slot {
                State::Hold(acc) => acc,
                _ => Accumulator::EMPTY,
            };
            out[*index as usize] = HoldStats {
                latest: acc.latest,
                peak: acc.peak,
                sum: acc.sum,
                count: acc.count,
            };
            *slot = State::Hold(Accumulator::EMPTY);
        }
    }
}

impl Default for HoldStats {
    fn default() -> Self {
        Self {
            latest: 0.0,
            peak: 0.0,
            sum: 0.0,
            count: 0,
        }
    }
}

/// The share of a time constant a sample (or `samples` samples) moves a
/// one-pole follower towards its target.
fn coefficient(seconds: f64, samples: f64, rate: f64) -> f64 {
    if seconds <= 0.0 {
        1.0
    } else {
        1.0 - (-samples / (rate * seconds)).exp()
    }
}

impl BlockRun {
    /// The block's scalar register `reg`, after a block.
    pub fn scalar(&self, reg: u32) -> Lanes {
        self.scalars[reg as usize]
    }

    /// The block's column register `reg`, after a block: one value per element.
    pub fn column(&self, reg: u32) -> &[f64] {
        let (base, len) = self.spans[reg as usize];
        &self.columns[base..base + len]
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

/// The span of a column argument, as its start and length.
fn column_of(arg: &Arg, spans: &[(usize, usize)]) -> Option<(usize, usize)> {
    match arg {
        Arg::Column(r) => Some(spans[*r as usize]),
        _ => None,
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

/// The value of `arg` at element `i`: a column's element, or the value of any other.
fn element(
    arg: &Arg,
    i: usize,
    scalars: &[Lanes],
    columns: &[f64],
    spans: &[(usize, usize)],
    frame: &[f64],
) -> Lanes {
    match arg {
        Arg::Column(r) => Lanes::scalar(columns[spans[*r as usize].0 + i]),
        other => read_scalar(other, scalars, frame),
    }
}

/// A block program run block by block for a live reader. Each block writes one
/// slot: the values of its `taps` (scalars as one value, columns as their
/// elements), then four values per frame output, its hold's latest, peak, sum
/// and count, for the reader to reduce over the frame's time.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LiveProgram {
    program: BlockProgram,
    taps: Vec<Reg>,
    samples: usize,
}

/// The values a frame output's hold writes to a slot.
pub const HOLD_VALUES: usize = 4;

impl LiveProgram {
    /// `samples` is the number of sample inputs each block takes.
    pub fn new(program: BlockProgram, taps: Vec<Reg>, samples: usize) -> Self {
        Self {
            program,
            taps,
            samples,
        }
    }

    pub fn program(&self) -> &BlockProgram {
        &self.program
    }

    pub fn sample_inputs(&self) -> usize {
        self.samples
    }

    /// The number of values one block writes to a slot.
    pub fn slot_len(&self) -> usize {
        self.taps.iter().map(|&reg| self.width(reg)).sum::<usize>()
            + HOLD_VALUES * self.program.frame_outputs()
    }

    /// The number of values a tapped register writes into a slot.
    pub fn width(&self, reg: Reg) -> usize {
        match reg {
            Reg::Scalar(_) => 1,
            Reg::Column(r) => self.program.column_len(r),
        }
    }

    /// Runs one block over `samples` (one slice per sample input) and writes its
    /// slot, `slot_len` values long. `holds` is scratch, reused between blocks.
    pub fn run_into(
        &self,
        run: &mut BlockRun,
        samples: &[&[f32]],
        slot: &mut [f32],
        holds: &mut Vec<HoldStats>,
    ) {
        assert_eq!(
            slot.len(),
            self.slot_len(),
            "a slot has the program's length"
        );
        self.program.run_block(
            run,
            BlockInput {
                samples,
                frame: &[],
            },
        );
        let mut at = 0;
        for &reg in &self.taps {
            match reg {
                Reg::Scalar(r) => {
                    slot[at] = run.scalar(r).v[0] as f32;
                    at += 1;
                }
                Reg::Column(r) => {
                    for (out, &x) in slot[at..].iter_mut().zip(run.column(r)) {
                        *out = x as f32;
                    }
                    at += self.program.column_len(r);
                }
            }
        }
        self.program.take_block_holds(run, holds);
        for stats in holds.iter() {
            slot[at] = stats.latest as f32;
            slot[at + 1] = stats.peak as f32;
            slot[at + 2] = stats.sum as f32;
            slot[at + 3] = stats.count as f32;
            at += HOLD_VALUES;
        }
    }
}
