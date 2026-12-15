//! The block tier's signal maths: how values reduce, how spectra and bands are
//! scaled, and the state the filters and spectra keep between blocks.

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

/// What a state slot holds, as the steps that use it set it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum StateKind {
    Idle,
    Wave,
    Hold,
    Follow,
    #[cfg(feature = "fft")]
    Ring {
        window: usize,
    },
    Flux {
        bins: usize,
    },
}

/// A magnitude a decibel value is floored at, so silence has a finite level.
pub const MIN_MAGNITUDE: f64 = 1e-6;

/// Below this flux an onset is never reported, whatever the threshold.
pub(crate) const FLUX_FLOOR: f64 = 1e-9;

/// The time constant of the running mean an onset's flux is compared with.
pub(crate) const ONSET_HISTORY_SECONDS: f64 = 1.0;

/// The lowest frequency a band starts at.
const LOWEST_BAND_HZ: f64 = 20.0;

impl Scale {
    pub(crate) fn decode(self, x: f64) -> f64 {
        match self {
            Self::Linear => x,
            Self::Decibels => 10f64.powf(x / 20.0),
        }
    }

    pub(crate) fn encode(self, magnitude: f64) -> f64 {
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

/// A Hold's accumulator over the samples since the frame last took it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Accumulator {
    pub(crate) latest: f64,
    pub(crate) peak: f64,
    pub(crate) sum: f64,
    pub(crate) count: u64,
    /// The frame output given at the last frame that had samples.
    pub(crate) held: f64,
}

impl Accumulator {
    pub(crate) const EMPTY: Self = Self {
        latest: 0.0,
        peak: 0.0,
        sum: 0.0,
        count: 0,
        held: 0.0,
    };

    pub(crate) fn add(&mut self, value: f64) {
        self.latest = value;
        self.peak = self.peak.max(value.abs());
        self.sum += value;
        self.count += 1;
    }
}

/// An onset's history: the magnitudes of the last block, and the running mean of the flux.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Flux {
    pub(crate) previous: Vec<f64>,
    pub(crate) mean: f64,
    pub(crate) cooldown: u32,
}

/// The share of a time constant a sample (or `samples` samples) moves a
/// one-pole follower towards its target.
pub(crate) fn coefficient(seconds: f64, samples: f64, rate: f64) -> f64 {
    if seconds <= 0.0 {
        1.0
    } else {
        1.0 - (-samples / (rate * seconds)).exp()
    }
}
