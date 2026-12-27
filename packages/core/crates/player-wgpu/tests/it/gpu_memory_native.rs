//! Measures the GPU memory this process holds, per stage of a plan's life: what `nvidia-smi`
//! lists for the process, and what wgpu's allocator holds (allocated and reserved). Run by hand:
//!
//! ```text
//! MEMORY_PROJECTS="fixtures/perf/demo.json@1920x1080,fixtures/gpu/feature-robust-2048/project.json@2048x2048" \
//!   MEMORY_HINTS=performance MEMORY_AS=editor \
//!   cargo test -p player-wgpu --test it gpu_memory_native:: -- --ignored --nocapture
//! ```
//!
//! `MEMORY_AS=fixture` draws as `gpu_fixtures` does: a second plan that leaves nothing out, and
//! the target read back every frame. `MEMORY_HINTS` is `performance` (the renderer's) or `memory`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;

use player_core::player::{ColourSpace, FrameInputs, Player};
use player_wgpu::{
    CompiledPlan, FrameRequest, PassShader, PlanInput, Renderer, shaders_from_render,
};
use serde_json::Value;
use shader_graph::codegen::{ShaderOptions, render_plan_wire_json, to_player_plan};
use shader_graph::graph::{GraphModel, GraphProject, ROOT_ID};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

/// What `nvidia-smi` lists this process as holding, in MiB.
fn smi_mib() -> Option<u64> {
    let out = Command::new("nvidia-smi")
        .args([
            "--query-compute-apps=pid,used_memory",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    let pid = std::process::id().to_string();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (p, m) = line.split_once(',')?;
            (p.trim() == pid).then(|| m.trim().parse::<u64>().ok())?
        })
        .next()
}

struct Scene {
    text: String,
    folder: PathBuf,
}

impl Scene {
    fn input(&self, edit: u32) -> Result<(PlanInput, Vec<u8>), String> {
        let project_json: Value = serde_json::from_str(&self.text).map_err(|e| e.to_string())?;
        let mut media = HashMap::new();
        let mut videos = HashSet::new();
        for asset in project_json["assets"].as_array().into_iter().flatten() {
            let id = asset["id"].as_str().ok_or("asset id")?;
            let file = asset["file"].as_str().ok_or("asset file")?;
            if asset["kind"].as_str() == Some("video") {
                videos.insert(id.to_owned());
                continue;
            }
            media.insert(
                id.to_owned(),
                fs::read(self.folder.join(file)).map_err(|e| format!("asset {id}: {e}"))?,
            );
        }
        let model =
            GraphModel::new(GraphProject::from_json(&self.text).map_err(|e| e.to_string())?);
        let options = ShaderOptions {
            uniform_scopes: vec![ROOT_ID.to_owned()],
            ..ShaderOptions::default()
        };
        let graph_plan = model
            .generate_with(&options)
            .map_err(|e| format!("codegen: {e}"))?
            .plan;
        let wire = render_plan_wire_json(&graph_plan);
        let mut shaders: Vec<PassShader> = shaders_from_render(&wire).map_err(|e| e.to_string())?;
        if edit > 0 {
            for shader in &mut shaders {
                shader.code.push_str(&format!("\n// edit {edit}\n"));
            }
        }
        let (plan, program) = to_player_plan(&graph_plan).map_err(|e| e.to_string())?;
        let player = Player::load(plan, program).map_err(|c| format!("load code {c}"))?;
        Ok((
            PlanInput {
                player,
                shaders,
                media,
                videos,
            },
            Vec::new(),
        ))
    }
}

/// The highest allocator figures and `nvidia-smi` reading seen since the last stage, sampled from
/// another thread: a frame's resources are alive together until its submission retires, which no
/// reading between frames shows.
#[derive(Default)]
struct Peaks {
    used: AtomicU64,
    reserved: AtomicU64,
    smi: AtomicU64,
    stop: AtomicBool,
}

fn sample(device: wgpu::Device, peaks: Arc<Peaks>) {
    let smi_peaks = peaks.clone();
    thread::spawn(move || {
        while !smi_peaks.stop.load(Ordering::Relaxed) {
            if let Some(m) = smi_mib() {
                smi_peaks.smi.fetch_max(m, Ordering::Relaxed);
            }
        }
    });
    thread::spawn(move || {
        while !peaks.stop.load(Ordering::Relaxed) {
            if let Some(a) = device.generate_allocator_report() {
                peaks
                    .used
                    .fetch_max(a.total_allocated_bytes, Ordering::Relaxed);
                peaks
                    .reserved
                    .fetch_max(a.total_reserved_bytes, Ordering::Relaxed);
            }
            thread::sleep(std::time::Duration::from_micros(500));
        }
    });
}

fn row(renderer: Option<&Renderer>, peaks: &Peaks, stage: &str) {
    let alloc = renderer.and_then(|r| {
        r.device().poll(wgpu::PollType::wait_indefinitely()).ok();
        r.device().generate_allocator_report()
    });
    let (a, r) = alloc.map_or((0.0, 0.0), |a| {
        (
            a.total_allocated_bytes as f64 / 1048576.0,
            a.total_reserved_bytes as f64 / 1048576.0,
        )
    });
    let smi = smi_mib().map_or("n/a".to_owned(), |m| m.to_string());
    let peak_used = peaks.used.swap(0, Ordering::Relaxed) as f64 / 1048576.0;
    let peak_reserved = peaks.reserved.swap(0, Ordering::Relaxed) as f64 / 1048576.0;
    let peak_smi = peaks.smi.swap(0, Ordering::Relaxed);
    println!(
        "  {stage:<20} smi {smi:>6}  allocator used {a:>8.1} reserved {r:>8.1}   peak since last: smi {peak_smi:>6} used {peak_used:>8.1} reserved {peak_reserved:>8.1}"
    );
}

fn frame(i: u32, canvas: (u32, u32)) -> FrameRequest<'static> {
    FrameRequest {
        inputs: FrameInputs {
            time: f64::from(i) / 60.0,
            delta: 1.0 / 60.0,
            frame: f64::from(i),
        },
        canvas,
        colour: ColourSpace::Srgb,
        present: None,
        exact_media: true,
        surface: None,
    }
}

fn draw(
    renderer: &mut Renderer,
    plans: &mut [CompiledPlan],
    i: u32,
    canvas: (u32, u32),
    read: bool,
) {
    for plan in plans.iter_mut() {
        renderer
            .draw(plan, frame(i, canvas))
            .expect("a frame draws");
        if std::env::var("MEMORY_PACED").is_ok() {
            renderer
                .device()
                .poll(wgpu::PollType::wait_indefinitely())
                .ok();
        }
        if read {
            let id = plan.target().expect("a target");
            let texture = plan.texture(id).expect("the target texture");
            let pixels = renderer.read_floats(texture).expect("read back");
            assert!(!pixels.is_empty());
        }
    }
}

fn device(hints: &str) -> Renderer {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        apply_limit_buckets: false,
    }))
    .expect("an adapter");
    let memory_hints = if hints == "memory" {
        wgpu::MemoryHints::MemoryUsage
    } else {
        wgpu::MemoryHints::Performance
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("memory"),
        default_queue: wgpu::QueueDescriptor { label: None },
        required_features: wgpu::Features::empty(),
        required_limits: adapter.limits(),
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        memory_hints,
        trace: wgpu::Trace::Off,
    }))
    .expect("a device");
    Renderer::from_device(device, queue)
}

#[test]
#[ignore = "a tool: run by hand, it needs a GPU and nvidia-smi"]
fn memory_by_stage() {
    let list = std::env::var("MEMORY_PROJECTS").expect("MEMORY_PROJECTS");
    let hints = std::env::var("MEMORY_HINTS").unwrap_or_default();
    let fixture = std::env::var("MEMORY_AS").is_ok_and(|v| v == "fixture");
    let frames: u32 = std::env::var("MEMORY_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);
    let edits: u32 = std::env::var("MEMORY_EDITS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20);
    for item in list.split(',') {
        let (path, size) = item.split_once('@').expect("path@WxH");
        let (w, h) = size.split_once('x').expect("WxH");
        let canvas: (u32, u32) = (w.parse().expect("w"), h.parse().expect("h"));
        let full_path = repo_root().join(path);
        let scene = Scene {
            text: fs::read_to_string(&full_path).expect("the project"),
            folder: full_path.parent().expect("a folder").to_path_buf(),
        };
        println!(
            "{path} at {w}x{h} (hints {}, as {})",
            if hints == "memory" {
                "memory"
            } else {
                "performance"
            },
            if fixture { "fixture" } else { "editor" }
        );
        let peaks = Arc::new(Peaks::default());
        row(None, &peaks, "process start");
        let mut renderer = device(&hints);
        sample(renderer.device().clone(), peaks.clone());
        row(Some(&renderer), &peaks, "device made");
        let compile = |renderer: &mut Renderer, edit: u32| -> Vec<CompiledPlan> {
            let (input, _) = scene.input(edit).expect("the plan");
            let mut plans = Vec::new();
            if fixture {
                let (second, _) = scene.input(edit).expect("the plan");
                let mut full = renderer.compile(second).expect("compiles");
                full.set_draw_all(true);
                full.set_alias(false);
                plans.push(full);
            }
            plans.insert(0, renderer.compile(input).expect("compiles"));
            plans
        };
        let mut plans = compile(&mut renderer, 0);
        row(Some(&renderer), &peaks, "plan loaded");
        draw(&mut renderer, &mut plans, 0, canvas, fixture);
        row(Some(&renderer), &peaks, "first frame");
        for i in 1..=frames {
            draw(&mut renderer, &mut plans, i, canvas, fixture);
        }
        row(Some(&renderer), &peaks, &format!("{frames} frames"));
        for edit in 1..=edits {
            let next = compile(&mut renderer, edit);
            let mut next = next;
            draw(&mut renderer, &mut next, 0, canvas, fixture);
            plans = next;
            if edit == 1 {
                row(Some(&renderer), &peaks, "after edit 1");
            }
        }
        row(Some(&renderer), &peaks, &format!("after {edits} edits"));
        let small = (canvas.0 / 2, canvas.1 / 2);
        draw(&mut renderer, &mut plans, 1, small, fixture);
        row(Some(&renderer), &peaks, "resized to half");
        draw(&mut renderer, &mut plans, 2, canvas, fixture);
        row(Some(&renderer), &peaks, "resized back");
        drop(plans);
        row(Some(&renderer), &peaks, "plans dropped");
        peaks.stop.store(true, Ordering::Relaxed);
        thread::sleep(std::time::Duration::from_millis(500));
        drop(renderer);
        row(None, &peaks, "renderer dropped");
    }
}
