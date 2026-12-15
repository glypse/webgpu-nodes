//! Writes the audio fixtures in `fixtures/audio`, which the audio tests read.
//! Run `cargo run -p shader-graph --example audio_fixtures` after changing a signal.

use std::f64::consts::TAU;
use std::path::Path;

const SECONDS: f64 = 0.25;

fn write(dir: &Path, name: &str, rate: u32, samples: &[f64]) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let path = dir.join(name);
    let mut writer = hound::WavWriter::create(&path, spec).expect("create the fixture");
    for &x in samples {
        let scaled = (x * f64::from(i16::MAX)).round().clamp(-32768.0, 32767.0);
        writer.write_sample(scaled as i16).expect("write a sample");
    }
    writer.finalize().expect("finish the fixture");
    println!("wrote {}", path.display());
}

fn frames(rate: u32) -> usize {
    (f64::from(rate) * SECONDS) as usize
}

fn sine(rate: u32, frequency: f64, amplitude: f64) -> Vec<f64> {
    (0..frames(rate))
        .map(|n| amplitude * (TAU * frequency * n as f64 / f64::from(rate)).sin())
        .collect()
}

/// Uniform white noise in [-amplitude, amplitude), from a fixed seed.
fn noise(rate: u32, amplitude: f64) -> Vec<f64> {
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    (0..frames(rate))
        .map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let unit = (state >> 11) as f64 / (1u64 << 53) as f64;
            amplitude * (2.0 * unit - 1.0)
        })
        .collect()
}

/// A short decaying click at each sample index.
fn clicks(rate: u32, at: &[usize]) -> Vec<f64> {
    let mut samples = vec![0.0; frames(rate)];
    for &start in at {
        for k in 0..8 {
            if let Some(slot) = samples.get_mut(start + k) {
                *slot = 0.9 * (-(k as f64) / 2.0).exp();
            }
        }
    }
    samples
}

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/audio");
    std::fs::create_dir_all(&dir).expect("create the fixtures folder");
    write(
        &dir,
        "sine-1000hz-44100.wav",
        44_100,
        &sine(44_100, 1000.0, 0.5),
    );
    write(&dir, "noise-44100.wav", 44_100, &noise(44_100, 0.25));
    let two: Vec<f64> = sine(48_000, 1875.0, 0.5)
        .iter()
        .zip(sine(48_000, 6000.0, 0.25))
        .map(|(a, b)| a + b)
        .collect();
    write(&dir, "two-tones-48000.wav", 48_000, &two);
    // Clicks 37 samples into blocks 18 and 46 of 128 samples each.
    write(
        &dir,
        "clicks-48000.wav",
        48_000,
        &clicks(48_000, &[2_341, 5_925]),
    );
}
