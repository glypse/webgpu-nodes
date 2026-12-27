//! The spectral and follower steps, against answers worked out by hand.

use frame_ir::Lanes;
use frame_ir::block::{BlockInput, BlockProgram, Scale, Spacing, band_ranges};
use frame_ir::block::{BlockKind, BlockStep};
use frame_ir::{In, Operand};

fn konst(value: f64) -> In {
    In::f32(Operand::Const(Lanes::scalar(value)))
}

fn col(reg: u32) -> In {
    In::f32(Operand::Reg {
        reg,
        component: None,
    })
}

const RATE: f64 = 48_000.0;
const BATCH: usize = 128;

fn input<'a>(samples: &'a [&'a [f32]]) -> BlockInput<'a> {
    BlockInput {
        samples,
        frame: &[],
    }
}

/// The spectrum of a window of `window` samples, fed block by block from `signal`.
fn spectrum_of(signal: &[f32], window: u32, scale: Scale) -> Vec<f64> {
    let program = BlockProgram::new(
        BATCH,
        vec![
            BlockStep::of(BlockKind::Load { sample: 0, out: 0 }),
            BlockStep::of(BlockKind::Spectrum {
                input: 0,
                window,
                scale,
                state: 0,
                out: 1,
            }),
        ],
        vec![1],
    );
    let mut run = program.run_state();
    for block in signal.chunks(BATCH) {
        let mut padded = [0.0f32; BATCH];
        padded[..block.len()].copy_from_slice(block);
        program.run_block(&mut run, input(&[&padded]));
    }
    run.elements(1).collect::<Vec<f64>>()
}

fn sine(frequency: f64, amplitude: f64, samples: usize) -> Vec<f32> {
    (0..samples)
        .map(|n| (amplitude * (std::f64::consts::TAU * frequency * n as f64 / RATE).sin()) as f32)
        .collect()
}

fn peak_bin(bins: &[f64]) -> usize {
    bins.iter()
        .enumerate()
        .fold(
            (0, f64::MIN),
            |best, (k, &m)| if m > best.1 { (k, m) } else { best },
        )
        .0
}

#[test]
fn a_sine_at_a_bin_centre_has_its_amplitude_in_that_bin() {
    // Bin 40 of a 1024 window is 40 * 48000 / 1024 = 1875 Hz.
    let bins = spectrum_of(&sine(1875.0, 0.5, 4096), 1024, Scale::Linear);
    assert_eq!(bins.len(), 512);
    assert_eq!(peak_bin(&bins), 40);
    // The window's first samples are still filling, so compare the last block's bins.
    assert!((bins[40] - 0.5).abs() < 0.01, "{}", bins[40]);
}

#[test]
fn a_sine_off_bin_centre_peaks_in_the_nearest_bin() {
    // 1000 Hz is bin 21.33 of a 1024 window: bin 21 is nearest.
    let bins = spectrum_of(&sine(1000.0, 1.0, 4096), 1024, Scale::Linear);
    assert_eq!(peak_bin(&bins), 21);
}

#[test]
fn two_tones_give_two_peaks() {
    let a = sine(1875.0, 0.5, 4096);
    let b = sine(6000.0, 0.25, 4096);
    let mixed: Vec<f32> = a.iter().zip(&b).map(|(x, y)| x + y).collect();
    let bins = spectrum_of(&mixed, 1024, Scale::Linear);
    let mut peaks: Vec<usize> = (1..bins.len() - 1)
        .filter(|&k| bins[k] > bins[k - 1] && bins[k] >= bins[k + 1] && bins[k] > 0.05)
        .collect();
    peaks.sort_unstable();
    assert_eq!(peaks, vec![40, 128], "bins {peaks:?}");
    assert!((bins[40] - 0.5).abs() < 0.01);
    assert!((bins[128] - 0.25).abs() < 0.01);
}

#[test]
fn decibels_are_twenty_log_ten_of_the_linear_magnitude() {
    let linear = spectrum_of(&sine(1875.0, 0.5, 4096), 1024, Scale::Linear);
    let db = spectrum_of(&sine(1875.0, 0.5, 4096), 1024, Scale::Decibels);
    assert!((db[40] - 20.0 * linear[40].log10()).abs() < 1e-9);
    // A silent bin floors at MIN_MAGNITUDE, -120 dB.
    assert!(db[300] >= -120.0 - 1e-9);
}

#[test]
fn band_ranges_cover_increasing_bins_with_at_least_one_each() {
    for spacing in [Spacing::Log, Spacing::Mel] {
        for count in [1, 8, 32] {
            let ranges = band_ranges(count, spacing, 1024, RATE);
            assert_eq!(ranges.len(), count);
            let mut last = 0;
            for (first, end) in ranges {
                assert!(end > first, "{spacing:?} {count}");
                assert!(first >= last, "{spacing:?} {count}");
                assert!(end as usize <= 512);
                last = first;
            }
        }
    }
}

#[test]
fn mel_bands_are_evenly_spaced_on_the_mel_scale() {
    let ranges = band_ranges(16, Spacing::Mel, 4096, RATE);
    let widths: Vec<u32> = ranges.iter().map(|(f, e)| e - f).collect();
    // The top bands span many more bins than the bottom ones.
    assert!(widths.last().unwrap() > widths.first().unwrap());
}

fn follow_program(attack: f64, release: f64) -> BlockProgram {
    BlockProgram::new(
        BATCH,
        vec![BlockStep::of(BlockKind::Follow {
            input: konst(1.0),
            attack,
            release,
            rectify: false,
            rate: RATE,
            state: 0,
            out: 0,
        })],
        vec![1],
    )
}

#[test]
fn a_follower_reaches_one_minus_one_over_e_after_one_time_constant() {
    let block_time = BATCH as f64 / RATE;
    let program = follow_program(block_time, block_time);
    let mut run = program.run_state();
    program.run_block(&mut run, input(&[]));
    let expected = 1.0 - (-1.0f64).exp();
    assert!((run.scalar(0).v[0] - expected).abs() < 1e-9);
    for _ in 0..50 {
        program.run_block(&mut run, input(&[]));
    }
    assert!((run.scalar(0).v[0] - 1.0).abs() < 1e-6);
}

#[test]
fn a_follower_rises_with_attack_and_falls_with_release() {
    let block_time = BATCH as f64 / RATE;
    // Attack instant, release one time constant: a falling step decays by 1/e.
    let program = BlockProgram::new(
        BATCH,
        vec![BlockStep::of(BlockKind::Follow {
            input: In::f32(Operand::Source(0)),
            attack: 0.0,
            release: block_time,
            rectify: false,
            rate: RATE,
            state: 0,
            out: 0,
        })],
        vec![1],
    );
    let mut run = program.run_state();
    let frame = |value: f64| BlockInput {
        samples: &[],
        frame: std::slice::from_ref(Box::leak(Box::new(value))),
    };
    program.run_block(&mut run, frame(1.0));
    assert!(
        (run.scalar(0).v[0] - 1.0).abs() < 1e-12,
        "attack is instant"
    );
    program.run_block(&mut run, frame(0.0));
    assert!((run.scalar(0).v[0] - (-1.0f64).exp()).abs() < 1e-9);
}

#[test]
fn an_envelope_follows_the_magnitude_of_a_sample_column() {
    let program = BlockProgram::new(
        BATCH,
        vec![
            BlockStep::of(BlockKind::Load { sample: 0, out: 0 }),
            BlockStep::of(BlockKind::Follow {
                input: col(0),
                attack: 0.0,
                release: 0.0,
                rectify: true,
                rate: RATE,
                state: 0,
                out: 1,
            }),
        ],
        vec![1],
    );
    let mut run = program.run_state();
    let mut samples = [0.0f32; BATCH];
    samples[5] = -0.75;
    program.run_block(&mut run, input(&[&samples]));
    assert_eq!(run.elements(1).nth(5).unwrap(), 0.75);
    assert_eq!(run.elements(1).nth(6).unwrap(), 0.0);
}

#[test]
fn a_click_fires_one_onset_in_the_block_it_is_in() {
    let window = 1024;
    let program = BlockProgram::new(
        BATCH,
        vec![
            BlockStep::of(BlockKind::Load { sample: 0, out: 0 }),
            BlockStep::of(BlockKind::Spectrum {
                input: 0,
                window,
                scale: Scale::Linear,
                state: 0,
                out: 1,
            }),
            BlockStep::of(BlockKind::Onset {
                input: 1,
                threshold: 2.0,
                refractory: 0.05,
                scale: Scale::Linear,
                rate: RATE,
                state: 1,
                flux: 2,
                trigger: 3,
            }),
        ],
        vec![1, 2],
    );
    let mut run = program.run_state();
    let click_blocks = [4usize, 30];
    let mut fired = Vec::new();
    for block in 0..45 {
        let mut samples = [0.0f32; BATCH];
        if click_blocks.contains(&block) {
            samples[37] = 1.0;
        }
        program.run_block(&mut run, input(&[&samples]));
        if run.scalar(3).v[0] == 1.0 {
            fired.push(block);
        }
    }
    assert_eq!(fired, click_blocks);
}
