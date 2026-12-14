//! Throwaway spike: a Tauri web UI beside a native wgpu preview, in one of three
//! composition modes (see the README). Platform code is behind `cfg`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod gfx;
mod mode;
mod native;
mod stats;
mod sweep;

use serde::{Deserialize, Serialize};
use tauri::window::WindowBuilder;
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder};

use mode::Mode;
use native::{Child, Host, LAYOUT, Layout};
use stats::{Rect, STATS, Snapshot, now_ms};
use sweep::Sweep;

/// The page's pane rectangle, in CSS pixels, with the device pixel ratio it was measured at.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneReport {
    pub rect: Rect,
    pub dpr: f64,
    pub viewport_w: f64,
    pub viewport_h: f64,
}

/// What the main thread places the preview with. Empty in mode C.
#[derive(Clone, Copy)]
struct Native {
    host: Option<Host>,
    child: Option<Child>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    mode: Mode,
    platform: &'static str,
    sweep: Option<Sweep>,
}

#[tauri::command]
fn config(mode: State<'_, Mode>, sweep: State<'_, Option<Sweep>>) -> Config {
    Config {
        mode: *mode,
        platform: std::env::consts::OS,
        sweep: *sweep,
    }
}

/// Stores the pane's layout and moves the native view there. The layout is computed on the main
/// thread, where the window's view geometry is read.
#[tauri::command]
fn set_pane(report: PaneReport, app: AppHandle, mode: State<'_, Mode>, native: State<'_, Native>) {
    let mode = *mode;
    if mode == Mode::C {
        return;
    }
    let native = *native;
    let _ = app.run_on_main_thread(move || place(mode, native, report));
}

fn place(mode: Mode, native: Native, report: PaneReport) {
    let Some(host) = native.host else {
        return;
    };
    let dpr = if report.dpr > 0.0 { report.dpr } else { 1.0 };
    let rect = report.rect;
    STATS.set_page_inset(host.page_inset(report.viewport_h));
    let layout = match mode {
        Mode::A => {
            // Mode A's child (Wayland only) covers the viewport, under the page.
            if let Some(child) = native.child {
                let viewport = Rect {
                    x: 0.0,
                    y: 0.0,
                    w: report.viewport_w,
                    h: report.viewport_h,
                };
                host.place(
                    child,
                    viewport,
                    (report.viewport_w, report.viewport_h),
                    dpr,
                );
            }
            host.layout(rect, (report.viewport_w, report.viewport_h), dpr)
        }
        Mode::B => {
            if let Some(child) = native.child {
                host.place(child, rect, (report.viewport_w, report.viewport_h), dpr);
            }
            Layout {
                surface: (rect.w, rect.h),
                pane: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: rect.w,
                    h: rect.h,
                },
                dpr,
            }
        }
        Mode::C => return,
    };
    *LAYOUT.lock().unwrap_or_else(|e| e.into_inner()) = layout;
    STATS.applied(now_ms(), rect);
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

/// Whether GTK will open an X11 display: `GDK_BACKEND` asks for X11 first, or there is no
/// Wayland display to use.
#[cfg(target_os = "linux")]
fn runs_on_x11() -> bool {
    let backend = std::env::var("GDK_BACKEND").unwrap_or_default();
    if backend.starts_with("x11") {
        return true;
    }
    std::env::var_os("WAYLAND_DISPLAY").is_none_or(|v| v.is_empty())
}

/// Mode A on a host that cannot draw under the page (X11): nothing is rendered.
fn mode_a_blocked(mode: Mode, native: &Native) -> bool {
    mode == Mode::A && native.host.is_some_and(|host| !native::mode_a_supported(&host))
}

fn main() {
    // WebKitGTK's DMA-BUF renderer fails on NVIDIA X11 ("Failed to create GBM buffer"), which
    // leaves the web view blank or grey. On Wayland the flag hides the page in mode A, so it is
    // set only for X11 runs, and only when the user has not chosen a value.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() && runs_on_x11() {
        // SAFETY: no other thread exists yet, so nothing reads the environment concurrently.
        unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") };
    }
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
            let sweep = sweep::from_env();
            app.manage(sweep);

            let main = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title(format!("desktop-spike, mode {mode:?}"))
                .inner_size(1280.0, 820.0)
                .min_inner_size(800.0, 560.0)
                .transparent(mode == Mode::A)
                .build()?;

            let instance = native::instance_descriptor(&main)?;
            if std::env::var_os("SPIKE_LOG").is_some()
                && let Ok(host) = Host::new(&main)
            {
                eprintln!("[spike] {}", host.describe());
                if let Ok(scale) = main.scale_factor() {
                    eprintln!("[spike] window scale factor {scale}");
                }
            }

            let native = match mode {
                Mode::A | Mode::B => match Host::new(&main) {
                    Ok(host) => {
                        let child = match mode {
                            Mode::B => host.add_child().map(Some),
                            _ => native::under_page_child(&host),
                        };
                        let child = child.unwrap_or_else(|error| {
                            STATS.set_error(error);
                            None
                        });
                        Native {
                            host: Some(host),
                            child,
                        }
                    }
                    Err(error) => {
                        STATS.set_error(error);
                        Native {
                            host: None,
                            child: None,
                        }
                    }
                },
                Mode::C => Native {
                    host: None,
                    child: None,
                },
            };
            if mode_a_blocked(mode, &native) {
                STATS.set_error(
                    "mode A isn't supported on X11: the preview would share the window WebKit \
                     paints. Run under Wayland, or use mode B or C."
                        .into(),
                );
            }
            native::keep_events_flowing(app.handle());
            app.manage(native);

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
                Mode::A if mode_a_blocked(mode, &native) => None,
                Mode::A => Some(match native.child {
                    Some(child) => gfx::Target::Child(child),
                    None => gfx::Target::Main(Box::new(main.clone())),
                }),
                Mode::B => native.child.map(gfx::Target::Child),
                Mode::C => match renderer.as_ref() {
                    Some(window) => Some(match native::content_child(window)? {
                        Some(child) => gfx::Target::Child(child),
                        None => gfx::Target::Renderer(Box::new(window.clone())),
                    }),
                    None => None,
                },
            };
            if let Some(target) = target {
                gfx::spawn(app.handle().clone(), mode, target, renderer, instance);
            }
            if let Some(sweep) = sweep {
                sweep::start(app.handle().clone(), mode, sweep);
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running the desktop-spike app");
}
