//! The scripted resize test, for desktops where simulated input doesn't reach the app.
//! `SPIKE_SWEEP=pane` moves the splitter from the page (see `main.ts`); `SPIKE_SWEEP=window`
//! resizes a window from here, on a timer. Either way, every second a line of frame and size
//! numbers goes to stderr, so the run can be read from the log.

use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, LogicalSize, Manager, Window};

use crate::mode::Mode;
use crate::native::LAYOUT;
use crate::stats::{STATS, now_ms};

/// What `SPIKE_SWEEP` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Sweep {
    Pane,
    Window,
}

/// One sweep cycle, in seconds, for both the pane and the window.
pub const PERIOD_S: f64 = 6.0;

/// The `SPIKE_SWEEP` setting, if it names a sweep.
pub fn from_env() -> Option<Sweep> {
    match std::env::var("SPIKE_SWEEP").ok()?.as_str() {
        "" => None,
        "pane" => Some(Sweep::Pane),
        "window" => Some(Sweep::Window),
        other => {
            eprintln!("[spike] SPIKE_SWEEP={other} is not pane or window; not sweeping");
            None
        }
    }
}

/// The window's logical size at `t` seconds: 1000 x 700 up to 1500 x 1000 and back.
fn size_at(t: f64) -> LogicalSize<f64> {
    let phase = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * t / PERIOD_S).cos();
    LogicalSize::new(1000.0 + 500.0 * phase, 700.0 + 300.0 * phase)
}

/// Resizes `window` every 16 ms along `size_at`. The driver runs until the app exits.
fn spawn_window_driver(window: Window) {
    let spawned = std::thread::Builder::new()
        .name("sweep-window".into())
        .spawn(move || {
            let start = Instant::now();
            loop {
                if let Err(error) = window.set_size(size_at(start.elapsed().as_secs_f64())) {
                    eprintln!("[spike] sweep resize failed: {error}");
                }
                std::thread::sleep(Duration::from_millis(16));
            }
        });
    if let Err(error) = spawned {
        eprintln!("[spike] could not start the window sweep: {error}");
    }
}

/// Logs one line a second: frame interval percentiles and maximum over the last second, frames
/// in it, slow configures (since the last line and in total), the surface and pane sizes, and
/// the window sizes.
fn spawn_logger(app: AppHandle, mode: Mode, sweep: Sweep) {
    let spawned = std::thread::Builder::new()
        .name("sweep-log".into())
        .spawn(move || {
            let start = Instant::now();
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let second = STATS.second(now_ms());
                let snapshot = STATS.snapshot(f64::MAX);
                let layout = *LAYOUT.lock().unwrap_or_else(|e| e.into_inner());
                let main = app
                    .get_webview_window("main")
                    .and_then(|w| Some((w.inner_size().ok()?, w.scale_factor().ok()?)))
                    .map(|(size, scale)| size.to_logical::<f64>(scale))
                    .map(|s| format!("{:.0}x{:.0}", s.width, s.height))
                    .unwrap_or_else(|| "-".into());
                let renderer = app
                    .get_window("renderer")
                    .and_then(|w| Some((w.inner_size().ok()?, w.scale_factor().ok()?)))
                    .map(|(size, scale)| size.to_logical::<f64>(scale))
                    .map(|s| format!("{:.0}x{:.0}", s.width, s.height))
                    .unwrap_or_else(|| "-".into());
                eprintln!(
                    "[sweep] {sweep:?} {mode:?} t {:.0} s frames {} p50 {} p95 {} max {} ms \
                     slow configures {} (total {}, {} configures) surface {}x{} px at {:.3} \
                     pane {:.0}x{:.0} pt window {main} renderer {renderer}",
                    start.elapsed().as_secs_f64(),
                    second.frames,
                    fmt(second.p50_ms),
                    fmt(second.p95_ms),
                    fmt(second.max_ms),
                    second.slow_configures_in_second,
                    second.slow_configures,
                    second.configures,
                    snapshot.info.surface_px.0,
                    snapshot.info.surface_px.1,
                    snapshot.info.surface_scale,
                    layout.pane.w,
                    layout.pane.h,
                );
            }
        });
    if let Err(error) = spawned {
        eprintln!("[spike] could not start the sweep log: {error}");
    }
}

fn fmt(value: Option<f64>) -> String {
    value.map_or("-".into(), |v| format!("{v:.1}"))
}

/// Starts the sweep's log, and for `window` the resizing of the window that the mode shows:
/// the renderer in mode C, otherwise the main window.
pub fn start(app: AppHandle, mode: Mode, sweep: Sweep) {
    spawn_logger(app.clone(), mode, sweep);
    // The renderer window opens behind the web window on some compositors, and a Wayland client
    // can't position itself; focusing it brings it up so the sweep can be seen.
    if mode == Mode::C
        && let Some(window) = app.get_window("renderer")
    {
        let _ = window.set_focus();
    }
    if sweep == Sweep::Window {
        let target = match mode {
            Mode::C => app.get_window("renderer"),
            Mode::A | Mode::B => app.get_window("main"),
        };
        match target {
            Some(window) => spawn_window_driver(window),
            None => eprintln!("[spike] no window to sweep"),
        }
    }
}
