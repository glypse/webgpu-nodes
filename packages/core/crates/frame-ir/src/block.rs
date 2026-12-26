//! The block tier's steps and runs: a block of samples runs every step once,
//! and each block-rate node's state persists between blocks. A frame reads the
//! holds of the blocks since it was last drawn; the live path reads each block.

use crate::dsp::{Accumulator, FLUX_FLOOR, Flux, ONSET_HISTORY_SECONDS, coefficient};
pub use crate::dsp::{
    HoldStats, MIN_MAGNITUDE, Reduction, Scale, Shape, Spacing, StateKind, band_ranges,
};
use crate::exec::Elements;
use crate::fft::Ring;
use crate::program::{
    FrameKind, In, Program, Run, StepKind, elements_of, input_len, read, set_len,
};
use crate::value::Lanes;

/// A block program is a program whose steps run once per block.
pub type BlockProgram = Program<BlockKind>;
/// One step of a block program.
pub type BlockStep = crate::program::Step<BlockKind>;

/// What a block program keeps between blocks: its registers and states.
pub type BlockRun = Run;

/// The frame values a block is given: the samples of each sample input, and
/// each frame value, held for the block.
#[derive(Clone, Copy, Debug)]
pub struct BlockInput<'a> {
    pub samples: &'a [&'a [f32]],
    pub frame: &'a [f64],
}

/// A block step: a frame step, or one of the block tier's.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BlockKind {
    Frame(FrameKind),
    /// Copies the block's sample input `sample` into a column.
    Load {
        sample: u32,
        out: u32,
    },
    /// Reduces a column to one value.
    Reduce {
        input: u32,
        reduction: Reduction,
        out: u32,
    },
    /// Writes a wave, continuing from the samples it wrote in earlier blocks.
    Wave(Box<Wave>),
    /// Takes a value (or each element of a column) into the frame output `out`'s
    /// accumulator; the frame reduces it with `reduction`.
    Hold {
        input: In,
        reduction: Reduction,
        state: u32,
        out: u32,
    },
    /// The magnitudes of the Hann-windowed spectrum of the last `window`
    /// samples, `window / 2` bins, bin `k` at `k * rate / window`. The window
    /// ends at the block's last sample, so a block's spectrum never sees the
    /// future.
    Spectrum {
        input: u32,
        window: u32,
        scale: Scale,
        state: u32,
        out: u32,
    },
    /// The power mean of a spectrum's magnitudes over each band's bins, as
    /// `ranges` gives them (see `band_ranges`).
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
        input: In,
        attack: f64,
        release: f64,
        rectify: bool,
        rate: f64,
        state: u32,
        out: u32,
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

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Wave {
    pub shape: Shape,
    pub frequency: In,
    pub amplitude: In,
    pub rate: f64,
    pub state: u32,
    pub out: u32,
}

/// What a state slot holds between blocks, kept until the run is dropped or
/// carried to a program with the same key.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Idle,
    Wave { sample: u64 },
    Hold(Accumulator),
    Follow(f64),
    Ring(Ring),
    Flux(Flux),
}

impl State {
    pub(crate) fn of_kind(kind: &StateKind) -> Self {
        match *kind {
            StateKind::Idle => Self::Idle,
            StateKind::Wave => Self::Wave { sample: 0 },
            StateKind::Hold => Self::Hold(Accumulator::EMPTY),
            StateKind::Follow => Self::Follow(0.0),
            StateKind::Ring { window } => Self::Ring(Ring::new(window)),
            StateKind::Flux { bins } => Self::Flux(Flux {
                previous: vec![0.0; bins],
                mean: 0.0,
                cooldown: 0,
            }),
        }
    }
}

impl StepKind for BlockKind {
    type Host<'a> = ();

    fn frame(&self) -> Option<&FrameKind> {
        match self {
            Self::Frame(kind) => Some(kind),
            _ => None,
        }
    }

    fn set_loop_lens(&self, batch: u32, lens: &mut Vec<u32>) {
        if let Self::Frame(kind) = self {
            kind.set_loop_lens(batch, lens);
        }
    }

    fn set_lens(&self, batch: u32, lens: &mut Vec<u32>) {
        match self {
            Self::Frame(kind) => kind.set_lens(batch, lens),
            Self::Load { out, .. } => set_len(lens, *out, batch),
            Self::Reduce { out, .. } => set_len(lens, *out, 1),
            Self::Wave(wave) => set_len(lens, wave.out, batch),
            Self::Hold { .. } => {}
            Self::Spectrum { window, out, .. } => set_len(lens, *out, window / 2),
            Self::Bands { ranges, out, .. } => set_len(lens, *out, ranges.len() as u32),
            Self::Follow { input, out, .. } => {
                let len = input_len(lens, Some(*input));
                set_len(lens, *out, len);
            }
            Self::Onset { flux, trigger, .. } => {
                set_len(lens, *flux, 1);
                set_len(lens, *trigger, 1);
            }
        }
    }

    fn state(&self, batch: u32, lens: &[u32]) -> Option<(u32, StateKind)> {
        match self {
            Self::Hold { state, .. } => Some((*state, StateKind::Hold)),
            Self::Wave(wave) => Some((wave.state, StateKind::Wave)),
            Self::Spectrum { state, window, .. } => Some((
                *state,
                StateKind::Ring {
                    window: *window as usize,
                },
            )),
            Self::Follow { state, .. } => Some((*state, StateKind::Follow)),
            Self::Onset { state, input, .. } => Some((
                *state,
                StateKind::Flux {
                    bins: lens.get(*input as usize).copied().unwrap_or(batch) as usize,
                },
            )),
            _ => None,
        }
    }

    fn frame_output(&self) -> Option<u32> {
        match self {
            Self::Hold { out, .. } => Some(*out),
            _ => None,
        }
    }

    fn initial_states(kinds: &[StateKind]) -> Vec<State> {
        kinds.iter().map(State::of_kind).collect()
    }
}

impl Program<BlockKind> {
    /// Runs every step, in order, over one batch: `sources` and `samples` are read as the steps name them.
    pub(crate) fn run_all(&self, run: &mut Run, sources: &[Lanes], samples: &[&[f32]]) {
        for step in &self.steps {
            match &*step.kind {
                BlockKind::Frame(kind) => {
                    self.exec_frame_kind(run, sources, (), kind, &[], Elements::All);
                }
                kind => exec(run, sources, samples, self.batch(), kind),
            }
        }
    }

    /// Runs one block: every step over the block's samples, with the frame
    /// values given as sources.
    pub fn run_block(&self, run: &mut Run, input: BlockInput<'_>) {
        let mut frame = std::mem::take(&mut run.frame_sources);
        frame.clear();
        frame.extend(input.frame.iter().map(|&x| Lanes::scalar(x)));
        self.run_all(run, &frame, input.samples);
        run.frame_sources = frame;
    }

    /// Reduces what the frame outputs' holds took since the last frame into
    /// the run's frame outputs, and starts their accumulators again. A hold
    /// that took nothing keeps the value it gave last.
    pub fn take_frame(&self, run: &mut Run) {
        for step in &self.steps {
            let BlockKind::Hold {
                reduction,
                state,
                out,
                ..
            } = &*step.kind
            else {
                continue;
            };
            let mut acc = match run.states[*state as usize] {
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
            run.states[*state as usize] = State::Hold(acc);
        }
    }

    /// The number of frame outputs (Hold steps) the program writes.
    pub fn frame_output_count(&self) -> usize {
        self.frame_outputs as usize
    }

    /// The reduction of each frame output, by its index.
    pub fn frame_reductions(&self) -> Vec<Reduction> {
        let mut reductions = vec![Reduction::Latest; self.frame_outputs as usize];
        for step in &self.steps {
            if let BlockKind::Hold { reduction, out, .. } = &*step.kind {
                reductions[*out as usize] = *reduction;
            }
        }
        reductions
    }

    /// What each frame output's hold took in the block just run, by index into
    /// `out`, which is resized to the frame outputs. Starts the holds again.
    pub fn take_block_holds(&self, run: &mut Run, out: &mut Vec<HoldStats>) {
        out.clear();
        out.resize(self.frame_outputs as usize, HoldStats::default());
        for step in &self.steps {
            let BlockKind::Hold {
                state, out: index, ..
            } = &*step.kind
            else {
                continue;
            };
            let acc = match run.states[*state as usize] {
                State::Hold(acc) => acc,
                _ => Accumulator::EMPTY,
            };
            out[*index as usize] = HoldStats {
                latest: acc.latest,
                peak: acc.peak,
                sum: acc.sum,
                count: acc.count,
            };
            run.states[*state as usize] = State::Hold(Accumulator::EMPTY);
        }
    }
}

/// Runs one block-tier step over `batch` elements. Frame steps do nothing here.
pub(crate) fn exec(
    run: &mut Run,
    sources: &[Lanes],
    samples: &[&[f32]],
    batch: usize,
    kind: &BlockKind,
) {
    match kind {
        BlockKind::Load { sample, out } => {
            let source = samples.get(*sample as usize).copied().unwrap_or(&[]);
            for i in 0..batch {
                let value = source.get(i).map_or(0.0, |&x| f64::from(x));
                run.put(*out, i, Lanes::scalar(value));
            }
        }
        BlockKind::Reduce {
            input,
            reduction,
            out,
        } => {
            let count = run.len_of(*input) as f64;
            let value = match reduction {
                Reduction::Rms => (run.elements(*input).map(|x| x * x).sum::<f64>() / count).sqrt(),
                Reduction::Peak => run.elements(*input).fold(0.0_f64, |m, x| m.max(x.abs())),
                Reduction::Mean => run.elements(*input).sum::<f64>() / count,
                Reduction::Latest => run.elements(*input).last().unwrap_or(0.0),
            };
            run.put(*out, 0, Lanes::scalar(f64::from(value as f32)));
        }
        BlockKind::Wave(wave) => {
            let Wave {
                shape,
                frequency,
                amplitude,
                rate,
                state,
                out,
            } = &**wave;
            let frequency = read(run, sources, *frequency, 0).v[0];
            let amplitude = read(run, sources, *amplitude, 0).v[0];
            let start = match run.states[*state as usize] {
                State::Wave { sample } => sample,
                _ => 0,
            };
            for i in 0..batch {
                let cycles = frequency * (start + i as u64) as f64 / rate;
                let phase = cycles - cycles.floor();
                let shape_value = match shape {
                    Shape::Sine => (std::f64::consts::TAU * phase).sin(),
                    Shape::Ramp => 2.0 * phase - 1.0,
                };
                let value = f64::from((amplitude * shape_value) as f32);
                run.put(*out, i, Lanes::scalar(value));
            }
            run.states[*state as usize] = State::Wave {
                sample: start + batch as u64,
            };
        }
        BlockKind::Hold { input, state, .. } => {
            let mut acc = match &run.states[*state as usize] {
                State::Hold(acc) => *acc,
                _ => Accumulator::EMPTY,
            };
            for i in 0..elements_of(run, Some(*input)) {
                acc.add(read(run, sources, *input, i).v[0]);
            }
            run.states[*state as usize] = State::Hold(acc);
        }
        BlockKind::Spectrum {
            input,
            scale,
            state,
            out,
            ..
        } => {
            if !matches!(run.states[*state as usize], State::Ring(_)) {
                return;
            }
            let State::Ring(mut ring) =
                std::mem::replace(&mut run.states[*state as usize], State::Idle)
            else {
                return;
            };
            for i in 0..run.len_of(*input) {
                ring.push(run.reg(*input, i).v[0]);
            }
            ring.magnitudes(*scale);
            for (k, &magnitude) in ring.bins.iter().enumerate() {
                run.put(*out, k, Lanes::scalar(magnitude));
            }
            run.states[*state as usize] = State::Ring(ring);
        }
        BlockKind::Bands {
            input,
            ranges,
            scale,
            out,
        } => {
            for (b, &(first, end)) in ranges.iter().enumerate() {
                let power: f64 = (first..end)
                    .map(|k| scale.decode(run.reg(*input, k as usize).v[0]).powi(2))
                    .sum();
                let mean = (power / f64::from(end - first)).sqrt();
                run.put(*out, b, Lanes::scalar(scale.encode(mean)));
            }
        }
        BlockKind::Follow {
            input,
            attack,
            release,
            rectify,
            rate,
            state,
            out,
        } => {
            let mut y = match run.states[*state as usize] {
                State::Follow(y) => y,
                _ => 0.0,
            };
            let shape = FollowShape {
                attack: *attack,
                release: *release,
                rectify: *rectify,
                rate: *rate,
            };
            let count = elements_of(run, Some(*input));
            if count > 1 {
                for i in 0..count {
                    let x = read(run, sources, *input, i).v[0];
                    let value = shape.step(&mut y, x, 1.0);
                    run.put(*out, i, Lanes::scalar(value));
                }
            } else {
                let x = read(run, sources, *input, 0).v[0];
                let value = shape.step(&mut y, x, batch as f64);
                for i in 0..run.len_of(*out) {
                    run.put(*out, i, Lanes::scalar(value));
                }
            }
            run.states[*state as usize] = State::Follow(y);
        }
        BlockKind::Onset {
            input,
            threshold,
            refractory,
            scale,
            rate,
            state,
            flux,
            trigger,
        } => {
            if !matches!(run.states[*state as usize], State::Flux(_)) {
                return;
            }
            let State::Flux(mut previous) =
                std::mem::replace(&mut run.states[*state as usize], State::Idle)
            else {
                return;
            };
            let mut rise = 0.0;
            for (k, last) in previous
                .previous
                .iter_mut()
                .enumerate()
                .take(run.len_of(*input))
            {
                let magnitude = scale.decode(run.reg(*input, k).v[0]);
                rise += (magnitude - *last).max(0.0);
                *last = magnitude;
            }
            let fires =
                previous.cooldown == 0 && rise > FLUX_FLOOR && rise > threshold * previous.mean;
            previous.cooldown = if fires {
                (refractory * rate / batch as f64).ceil() as u32
            } else {
                previous.cooldown.saturating_sub(1)
            };
            previous.mean +=
                coefficient(ONSET_HISTORY_SECONDS, batch as f64, *rate) * (rise - previous.mean);
            run.states[*state as usize] = State::Flux(previous);
            run.put(*flux, 0, Lanes::scalar(rise));
            run.put(*trigger, 0, Lanes::scalar(if fires { 1.0 } else { 0.0 }));
        }
        BlockKind::Frame(_) => {}
    }
}

/// A one-pole follower's time constants and mode, shared by its elements.
struct FollowShape {
    attack: f64,
    release: f64,
    rectify: bool,
    rate: f64,
}

impl FollowShape {
    /// Moves `y` towards `x` over `samples` samples and returns the new value.
    fn step(&self, y: &mut f64, x: f64, samples: f64) -> f64 {
        let x = if self.rectify { x.abs() } else { x };
        let seconds = if x > *y { self.attack } else { self.release };
        *y += coefficient(seconds, samples, self.rate) * (x - *y);
        *y
    }
}

/// The values a frame output's hold writes to a slot.
pub const HOLD_VALUES: usize = 4;

/// A block program run block by block for a live reader. Each block writes one
/// slot: the values of its `taps` (scalars as one value, columns as their
/// elements), then four values per frame output, its hold's latest, peak, sum
/// and count, for the reader to reduce over the frame's time.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LiveProgram {
    program: BlockProgram,
    taps: Vec<u32>,
    samples: usize,
}

impl LiveProgram {
    /// `samples` is the number of sample inputs each block takes.
    pub fn new(program: BlockProgram, taps: Vec<u32>, samples: usize) -> Self {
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
        self.taps
            .iter()
            .map(|&reg| self.program.column_len(reg))
            .sum::<usize>()
            + HOLD_VALUES * self.program.frame_outputs as usize
    }

    /// Runs one block over `samples` (one slice per sample input) and writes its
    /// slot, `slot_len` values long. `holds` is scratch, reused between blocks.
    pub fn run_into(
        &self,
        run: &mut Run,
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
            for i in 0..self.program.column_len(reg) {
                slot[at] = run.reg(reg, i).v[0] as f32;
                at += 1;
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
