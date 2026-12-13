//! Throwaway spike: a Tauri web UI beside a native wgpu preview, in one of three
//! composition modes (see the README). Platform code is behind `cfg`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod gfx;
mod mode;
mod native;
mod stats;

use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::window::WindowBuilder;
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use mode::Mode;
use native::ChildView;
use stats::{Rect, STATS, Snapshot, now_ms};

/// The page's pane rectangle, in CSS pixels, with the device pixel ratio it was measured at.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneReport {
    pub rect: Rect,
    pub dpr: f64,
    pub viewport_w: f64,
    pub viewport_h: f64,
}

pub static PANE: Mutex<PaneReport> = Mutex::new(PaneReport {
    rect: Rect {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
    },
    dpr: 1.0,
    viewport_w: 0.0,
    viewport_h: 0.0,
});

struct ChildSlot(Option<ChildView>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    mode: Mode,
    platform: &'static str,
}

#[tauri::command]
fn config(mode: State<'_, Mode>) -> Config {
    Config {
        mode: *mode,
        platform: std::env::consts::OS,
    }
}

#[tauri::command]
fn set_pane(report: PaneReport, app: AppHandle, mode: State<'_, Mode>, child: State<'_, ChildSlot>) {
    *PANE.lock().unwrap_or_else(|e| e.into_inner()) = report;
    if *mode == Mode::B {
        if let Some(child) = child.0 {
            let rect = report.rect;
            let _ = app.run_on_main_thread(move || {
                native::place(child, rect);
                STATS.applied(now_ms(), rect);
            });
        }
    }
}

#[tauri::command]
fn pointer(x: f64, y: f64, kind: String) {
    STATS.pointer("page", &kind, x, y);
}

#[tauri::command]
fn stats_snapshot(since: f64) -> Snapshot {
    STATS.snapshot(since)
}

/// Restarts the app in another mode: a new process with `--mode`, then this one exits.
#[tauri::command]
fn switch_mode(mode: String, app: AppHandle) -> Result<(), String> {
    Mode::parse(&mode).ok_or_else(|| format!("unknown mode {mode}"))?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    std::process::Command::new(exe)
        .arg("--mode")
        .arg(&mode)
        .spawn()
        .map_err(|e| e.to_string())?;
    app.exit(0);
    Ok(())
}

#[cfg(target_os = "macos")]
fn content_view(window: &WebviewWindow) -> Result<*mut std::ffi::c_void, String> {
    window.ns_view().map_err(|e| e.to_string())
}

#[cfg(not(target_os = "macos"))]
fn content_view(_window: &WebviewWindow) -> Result<*mut std::ffi::c_void, String> {
    Ok(std::ptr::null_mut())
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            config,
            set_pane,
            pointer,
            stats_snapshot,
            switch_mode
        ])
        .setup(|app| {
            let mode = Mode::from_args();
            app.manage(mode);

            let main = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title(format!("desktop-spike, mode {mode:?}"))
                .inner_size(1280.0, 820.0)
                .min_inner_size(800.0, 560.0)
                .transparent(mode == Mode::A)
                .build()?;

            let child = if mode == Mode::B {
                match content_view(&main).and_then(native::add_child_view) {
                    Ok(child) => Some(child),
                    Err(error) => {
                        STATS.set_error(error);
                        None
                    }
                }
            } else {
                None
            };
            app.manage(ChildSlot(child));

            let renderer = if mode == Mode::C {
                Some(
                    WindowBuilder::new(app, "renderer")
                        .title("desktop-spike, preview")
                        .inner_size(960.0, 600.0)
                        .min_inner_size(320.0, 200.0)
                        .build()?,
                )
            } else {
                None
            };

            let target = match mode {
                Mode::A => Some(gfx::Target::Main(main.clone())),
                Mode::B => child.map(gfx::Target::Child),
                Mode::C => renderer.clone().map(gfx::Target::Renderer),
            };
            if let Some(target) = target {
                gfx::spawn(app.handle().clone(), mode, target, renderer);
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running the desktop-spike app");
}
