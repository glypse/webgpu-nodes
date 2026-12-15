//! The spectrum's transform: the last `window` samples, Hann-windowed and
//! transformed each block.

use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

use crate::dsp::Scale;

/// The last `window` samples, a circular buffer, with the FFT that windows
/// them and the magnitudes of the last transform. Every buffer is allocated
/// when the run is made, not per block.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Ring {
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
    /// The magnitudes of the last transform, one per bin.
    pub(crate) bins: Vec<f64>,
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
    pub(crate) fn new(window: usize) -> Self {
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
            bins: vec![0.0; window / 2],
        }
    }

    pub(crate) fn push(&mut self, x: f64) {
        self.samples[self.head] = x;
        self.head = (self.head + 1) % self.samples.len();
    }

    /// Writes the windowed spectrum of the samples held into `bins`.
    pub(crate) fn magnitudes(&mut self, scale: Scale) {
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
        for (bin, slot) in self.bins.iter_mut().enumerate() {
            *slot = scale.encode(self.gain * self.spectrum[bin].norm());
        }
    }
}
