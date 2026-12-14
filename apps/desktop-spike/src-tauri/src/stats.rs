//! Frame and pane-sync samples from the native side, read by the page's overlay.

use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const KEEP_FRAMES: usize = 1200;
const SUMMARY_FRAMES: usize = 600;
/// A surface configure at least this long (one 60 Hz frame) counts as slow.
const SLOW_CONFIGURE_MS: f64 = 16.0;

/// A rectangle in CSS pixels, relative to the web view's top-left corner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameSample {
    /// Epoch milliseconds, the same clock the page's `Date.now()` reads.
    pub t: f64,
    pub interval_ms: f64,
}

/// A pane rectangle the native side started drawing with.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Applied {
    pub t: f64,
    pub rect: Rect,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub adapter: String,
    pub backend: String,
    pub surface_format: String,
    pub surface_formats: Vec<String>,
    pub alpha_mode: String,
    pub layer_colour_space: String,
    pub surface_px: (u32, u32),
    /// The pixel scale the surface is sized at: the compositor's fractional scale on Wayland, else
    /// the page's device pixel ratio.
    pub surface_scale: f64,
    /// Points between the web view's top and the page's top (see `native`).
    pub page_inset_pt: f64,
    pub colour: String,
    pub note: String,
}

/// The frames of the last second, and the swapchain configures.
#[derive(Clone, Copy, Debug)]
pub struct Second {
    pub frames: usize,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub max_ms: Option<f64>,
    pub slow_configures_in_second: u64,
    pub slow_configures: u64,
    pub configures: u64,
}

#[derive(Default)]
struct Inner {
    frames: VecDeque<FrameSample>,
    applied: VecDeque<Applied>,
    configures: u64,
    slow_configures: u64,
    /// `slow_configures` as of the last `second` call.
    slow_at_last_second: u64,
    pointer_events: u64,
    last_pointer: Option<String>,
    info: Info,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub frames: Vec<FrameSample>,
    pub applied: Vec<Applied>,
    pub frame_p50_ms: Option<f64>,
    pub frame_p95_ms: Option<f64>,
    pub pointer_events: u64,
    pub last_pointer: Option<String>,
    pub error: Option<String>,
    pub info: Info,
}

pub static STATS: LazyLock<Stats> = LazyLock::new(Stats::default);

#[derive(Default)]
pub struct Stats {
    inner: Mutex<Inner>,
}

pub fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let index = ((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len()) - 1;
    Some(sorted[index])
}

impl Stats {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn frame(&self, t: f64, interval_ms: f64) {
        let mut inner = self.lock();
        inner.frames.push_back(FrameSample { t, interval_ms });
        if inner.frames.len() > KEEP_FRAMES {
            inner.frames.pop_front();
        }
    }

    /// Records a pane rectangle the native surface is drawn at, from the moment it's first used.
    pub fn applied(&self, t: f64, rect: Rect) {
        let mut inner = self.lock();
        if inner.applied.back().is_some_and(|last| last.rect == rect) {
            return;
        }
        inner.applied.push_back(Applied { t, rect });
        if inner.applied.len() > KEEP_FRAMES {
            inner.applied.pop_front();
        }
    }

    /// Counts a swapchain configure that took `ms` milliseconds.
    pub fn configured(&self, ms: f64) {
        let mut inner = self.lock();
        inner.configures += 1;
        if ms >= SLOW_CONFIGURE_MS {
            inner.slow_configures += 1;
        }
    }

    /// The frames whose start is within the last second of `now`, with their interval
    /// percentiles and maximum, and the configures since the previous call.
    pub fn second(&self, now: f64) -> Second {
        let mut inner = self.lock();
        let mut intervals: Vec<f64> = inner
            .frames
            .iter()
            .filter(|f| f.t > now - 1000.0)
            .map(|f| f.interval_ms)
            .collect();
        intervals.sort_by(f64::total_cmp);
        let slow_in_second = inner.slow_configures - inner.slow_at_last_second;
        inner.slow_at_last_second = inner.slow_configures;
        Second {
            frames: intervals.len(),
            p50_ms: percentile(&intervals, 0.5),
            p95_ms: percentile(&intervals, 0.95),
            max_ms: intervals.last().copied(),
            slow_configures_in_second: slow_in_second,
            slow_configures: inner.slow_configures,
            configures: inner.configures,
        }
    }

    pub fn pointer(&self, source: &str, kind: &str, x: f64, y: f64) {
        let mut inner = self.lock();
        inner.pointer_events += 1;
        inner.last_pointer = Some(format!("{source} {kind} at {x:.0},{y:.0}"));
    }

    pub fn set_info(&self, info: Info) {
        self.lock().info = info;
    }

    pub fn set_layer_colour_space(&self, space: String) {
        self.lock().info.layer_colour_space = space;
    }

    pub fn set_page_inset(&self, inset: f64) {
        self.lock().info.page_inset_pt = inset;
    }

    pub fn set_surface_px(&self, px: (u32, u32)) {
        self.lock().info.surface_px = px;
    }

    pub fn set_surface_scale(&self, scale: f64) {
        self.lock().info.surface_scale = scale;
    }

    pub fn set_error(&self, message: String) {
        self.lock().error = Some(message);
    }

    pub fn snapshot(&self, since: f64) -> Snapshot {
        let inner = self.lock();
        let mut intervals: Vec<f64> = inner
            .frames
            .iter()
            .rev()
            .take(SUMMARY_FRAMES)
            .map(|f| f.interval_ms)
            .collect();
        intervals.sort_by(f64::total_cmp);
        Snapshot {
            frames: inner
                .frames
                .iter()
                .filter(|f| f.t > since)
                .cloned()
                .collect(),
            applied: inner
                .applied
                .iter()
                .filter(|a| a.t > since)
                .copied()
                .collect(),
            frame_p50_ms: percentile(&intervals, 0.5),
            frame_p95_ms: percentile(&intervals, 0.95),
            pointer_events: inner.pointer_events,
            last_pointer: inner.last_pointer.clone(),
            error: inner.error.clone(),
            info: inner.info.clone(),
        }
    }
}
