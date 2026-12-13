//! The native preview: a wgpu device, a compiled `project.bin` and a frame loop that draws
//! it onto the surface the composition mode gives it.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use player_core::player::{ColourSpace, FrameInputs, Present, PresentTo};
use player_wgpu::{FrameRequest, Project, Renderer};
use tauri::{AppHandle, WebviewWindow, Window};

use crate::PANE;
use crate::mode::Mode;
use crate::native::{self, ChildView};
use crate::stats::{Info, Rect, STATS, now_ms};

const PROJECT: &[u8] = include_bytes!("../../assets/project.bin");

/// The window or view the preview is drawn into.
pub enum Target {
    /// Mode A: the main window, under its transparent web view.
    Main(WebviewWindow),
    /// Mode B: the child view over the pane.
    Child(ChildView),
    /// Mode C: the renderer window.
    Renderer(Window),
}

const BLIT: &str = r#"
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn blit_vertex(@builtin(vertex_index) index: u32) -> Vertex {
    let corner = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    var out: Vertex;
    out.position = vec4f(corner * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2f(corner.x, 1.0 - corner.y);
    return out;
}

@fragment
fn blit_fragment(in: Vertex) -> @location(0) vec4f {
    return textureSample(source, source_sampler, in.uv);
}
"#;

/// Copies the preview's texture into a viewport of the surface (mode A).
struct Blit {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl Blit {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pane blit"),
            source: wgpu::ShaderSource::Wgsl(BLIT.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pane blit"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pane blit"),
            bind_group_layouts: &[&layout],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pane blit"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("blit_vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("blit_fragment"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            pipeline,
            layout,
            sampler,
        }
    }

    fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        target: &wgpu::TextureView,
        viewport: (f32, f32, f32, f32),
    ) {
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pane blit"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pane blit"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let (x, y, w, h) = viewport;
        pass.set_viewport(x, y, w, h, 0.0, 1.0);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}

fn physical(css: f64, dpr: f64) -> u32 {
    (css * dpr).round().max(0.0) as u32
}

fn configure(
    surface: &wgpu::Surface<'static>,
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    alpha_mode: wgpu::CompositeAlphaMode,
    (width, height): (u32, u32),
    usage: wgpu::TextureUsages,
) {
    surface.configure(
        device,
        &wgpu::SurfaceConfiguration {
            usage,
            format,
            width,
            height,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
        },
    );
}

/// Makes the surface for the target. Runs on the main thread, where AppKit's view work belongs.
fn make_surface(instance: &wgpu::Instance, target: &Target) -> Result<wgpu::Surface<'static>, String> {
    match target {
        Target::Main(window) => instance.create_surface(window.clone()).map_err(|e| e.to_string()),
        Target::Renderer(window) => instance.create_surface(window.clone()).map_err(|e| e.to_string()),
        Target::Child(child) => native::child_surface(instance, *child),
    }
}

/// The native view the preview draws into, as a pointer that can cross to the main thread.
fn target_view(target: &Target) -> Option<usize> {
    match target {
        Target::Main(window) => window.ns_view().ok().map(|view| view as usize),
        Target::Renderer(window) => window.ns_view().ok().map(|view| view as usize),
        Target::Child(child) => Some(native::child_view_ptr(*child)),
    }
}

/// Starts the frame loop on its own thread. The loop runs until the app exits.
pub fn spawn(app: AppHandle, mode: Mode, target: Target, size_window: Option<Window>) {
    let spawned = std::thread::Builder::new()
        .name("preview-renderer".into())
        .spawn(move || {
            if let Err(message) = run(app, mode, target, size_window) {
                eprintln!("preview renderer stopped: {message}");
                STATS.set_error(message);
            }
        });
    if let Err(error) = spawned {
        STATS.set_error(error.to_string());
    }
}

fn run(app: AppHandle, mode: Mode, target: Target, size_window: Option<Window>) -> Result<(), String> {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::from_env_or_default());
    let (tx, rx) = mpsc::channel();
    let on_main = instance.clone();
    let view = target_view(&target);
    app.run_on_main_thread(move || {
        let _ = tx.send(make_surface(&on_main, &target));
    })
    .map_err(|e| e.to_string())?;
    let surface = rx.recv().map_err(|e| e.to_string())??;

    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: Some(&surface),
    }))
    .map_err(|e| format!("no adapter for the surface: {e}"))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("desktop-spike"),
        required_features: wgpu::Features::empty(),
        required_limits: adapter.limits(),
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        memory_hints: wgpu::MemoryHints::Performance,
        trace: wgpu::Trace::Off,
    }))
    .map_err(|e| e.to_string())?;

    let caps = surface.get_capabilities(&adapter);
    // Frames are read back for the PNG snapshot, so the surface may need COPY_SRC.
    let usage = if caps.usages.contains(wgpu::TextureUsages::COPY_SRC) {
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC
    } else {
        wgpu::TextureUsages::RENDER_ATTACHMENT
    };
    let format = *caps.formats.first().ok_or("the surface has no formats")?;
    // Mode A draws under a transparent web view, so its surface must composite with alpha.
    let alpha_mode = match mode {
        Mode::A => [
            wgpu::CompositeAlphaMode::PostMultiplied,
            wgpu::CompositeAlphaMode::PreMultiplied,
        ]
        .into_iter()
        .find(|m| caps.alpha_modes.contains(m))
        .unwrap_or(caps.alpha_modes[0]),
        _ => caps.alpha_modes[0],
    };

    let mut renderer = Renderer::from_device(device, queue);
    let device = renderer.device().clone();
    let queue = renderer.queue().clone();

    let project = Project::read(PROJECT).map_err(|e| e.to_string())?;
    if !project.assets.is_empty() {
        return Err("the spike's project has assets; it only loads projects without them".into());
    }
    let fps = project.fps;
    let colour = if project.display_p3 {
        ColourSpace::DisplayP3
    } else {
        ColourSpace::Srgb
    };
    let mut plan = renderer
        .compile(project.plan_input(HashMap::new()).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let blit = Blit::new(&device, format);

    let adapter_info = adapter.get_info();
    STATS.set_info(Info {
        adapter: adapter_info.name,
        backend: format!("{:?}", adapter_info.backend),
        surface_format: format!("{format:?}"),
        surface_formats: caps.formats.iter().map(|f| format!("{f:?}")).collect(),
        alpha_mode: format!("{alpha_mode:?}"),
        layer_colour_space: "pending until the first configure".into(),
        surface_px: (0, 0),
        colour: format!("{colour:?}"),
        note: format!("mode {mode:?}"),
    });

    let start = Instant::now();
    let log_every_second = std::env::var_os("SPIKE_LOG").is_some();
    let snapshot_path = std::env::var_os("SPIKE_SNAPSHOT_DIR")
        .map(|dir| std::path::PathBuf::from(dir).join(format!("mode-{}.png", format!("{mode:?}").to_lowercase())));
    let surface_format_label = format!("{format:?}");
    let mut frame_count: u64 = 0;
    let mut described = false;
    let mut last_start: Option<Instant> = None;
    let mut configured: Option<(u32, u32)> = None;
    let mut intermediate: Option<(wgpu::Texture, (u32, u32))> = None;
    let mut last_rect: Option<Rect> = None;

    loop {
        let report = *PANE.lock().unwrap_or_else(|e| e.into_inner());
        let frame_start = Instant::now();
        if let Some(previous) = last_start {
            let interval = frame_start.duration_since(previous).as_secs_f64() * 1000.0;
            STATS.frame(now_ms(), interval);
        }
        last_start = Some(frame_start);
        let time = frame_start.duration_since(start).as_secs_f64();
        let inputs = FrameInputs {
            time,
            delta: 1.0 / fps,
            frame: (time * fps).floor(),
        };
        let present = Some(Present {
            to: PresentTo::Surface(0),
            colour,
            premultiply: false,
        });
        let dpr = if report.dpr > 0.0 { report.dpr } else { 1.0 };

        if log_every_second && frame_count % 120 == 0 {
            let snapshot = STATS.snapshot(f64::MAX);
            eprintln!(
                "[spike] mode {mode:?} frames {frame_count} p50 {:?} ms p95 {:?} ms surface {} {} layer {}",
                snapshot.frame_p50_ms,
                snapshot.frame_p95_ms,
                surface_format_label,
                snapshot.info.alpha_mode,
                snapshot.info.layer_colour_space,
            );
        }
        frame_count += 1;
        match mode {
            Mode::A => {
                let window = (
                    physical(report.viewport_w, dpr),
                    physical(report.viewport_h, dpr),
                );
                if window.0 == 0 || window.1 == 0 {
                    std::thread::sleep(Duration::from_millis(16));
                    continue;
                }
                if configured != Some(window) {
                    configure(&surface, &device, format, alpha_mode, window, usage);
                    configured = Some(window);
                    describe_layer(&app, view, &mut described);
                }
                if last_rect != Some(report.rect) {
                    STATS.applied(now_ms(), report.rect);
                    last_rect = Some(report.rect);
                }
                let x = physical(report.rect.x, dpr);
                let y = physical(report.rect.y, dpr);
                let w = physical(report.rect.w, dpr).max(1);
                let h = physical(report.rect.h, dpr).max(1);
                if intermediate.as_ref().map(|(_, s)| *s) != Some((w, h)) {
                    intermediate = Some((make_intermediate(&device, format, (w, h)), (w, h)));
                }
                let Some((texture, _)) = intermediate.as_ref() else {
                    return Err("no intermediate texture".into());
                };
                renderer
                    .draw(
                        &mut plan,
                        FrameRequest {
                            inputs,
                            canvas: (w, h),
                            colour,
                            present,
                            exact_media: false,
                            surface: Some(texture),
                        },
                    )
                    .map_err(|e| e.to_string())?;
                let Some(frame) = acquire(&surface)? else {
                    configured = None;
                    continue;
                };
                let view = frame.texture.create_view(&Default::default());
                let source = texture.create_view(&Default::default());
                let mut encoder =
                    device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
                blit.encode(
                    &device,
                    &mut encoder,
                    &source,
                    &view,
                    (x as f32, y as f32, w as f32, h as f32),
                );
                queue.submit([encoder.finish()]);
                take_snapshot(&device, &queue, &frame.texture, format, &snapshot_path, frame_count)?;
                frame.present();
            }
            Mode::B => {
                let size = (
                    physical(report.rect.w, dpr).max(1),
                    physical(report.rect.h, dpr).max(1),
                );
                if configured != Some(size) {
                    configure(&surface, &device, format, alpha_mode, size, usage);
                    configured = Some(size);
                    describe_layer(&app, view, &mut described);
                }
                let Some(frame) = acquire(&surface)? else {
                    configured = None;
                    continue;
                };
                renderer
                    .draw(
                        &mut plan,
                        FrameRequest {
                            inputs,
                            canvas: size,
                            colour,
                            present,
                            exact_media: false,
                            surface: Some(&frame.texture),
                        },
                    )
                    .map_err(|e| e.to_string())?;
                take_snapshot(&device, &queue, &frame.texture, format, &snapshot_path, frame_count)?;
                frame.present();
            }
            Mode::C => {
                let window = size_window.as_ref().ok_or("mode C has no renderer window")?;
                let size = window.inner_size().map_err(|e| e.to_string())?;
                let size = (size.width.max(1), size.height.max(1));
                if configured != Some(size) {
                    configure(&surface, &device, format, alpha_mode, size, usage);
                    configured = Some(size);
                    describe_layer(&app, view, &mut described);
                }
                let Some(frame) = acquire(&surface)? else {
                    configured = None;
                    continue;
                };
                renderer
                    .draw(
                        &mut plan,
                        FrameRequest {
                            inputs,
                            canvas: size,
                            colour,
                            present,
                            exact_media: false,
                            surface: Some(&frame.texture),
                        },
                    )
                    .map_err(|e| e.to_string())?;
                take_snapshot(&device, &queue, &frame.texture, format, &snapshot_path, frame_count)?;
                frame.present();
            }
        }
    }
}

/// Writes a surface frame to `<SPIKE_SNAPSHOT_DIR>/mode-<mode>.png`, read back from the GPU
/// before it is presented. Used to check what the preview draws, since the window's own
/// pixels can't be captured without screen-recording permission.
fn snapshot(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    format: wgpu::TextureFormat,
    path: &std::path::Path,
) -> Result<(), String> {
    let size = texture.size();
    let bytes_per_row = (size.width * 4).next_multiple_of(256);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("snapshot"),
        size: u64::from(bytes_per_row) * u64::from(size.height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(size.height),
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    let (tx, rx) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| e.to_string())?;
    rx.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
    let data = slice.get_mapped_range();
    let bgra = matches!(
        format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    );
    let mut rgba = Vec::with_capacity((size.width * size.height * 4) as usize);
    for row in data.chunks(bytes_per_row as usize).take(size.height as usize) {
        for pixel in row[..(size.width * 4) as usize].chunks_exact(4) {
            if bgra {
                rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
            } else {
                rgba.extend_from_slice(pixel);
            }
        }
    }
    drop(data);
    buffer.unmap();
    image::save_buffer(path, &rgba, size.width, size.height, image::ColorType::Rgba8)
        .map_err(|e| e.to_string())
}

/// Reads the view's layer colour space once wgpu has made the layer a Metal layer.
fn describe_layer(app: &AppHandle, view: Option<usize>, described: &mut bool) {
    if *described {
        return;
    }
    *described = true;
    let Some(view) = view else {
        return;
    };
    let _ = app.run_on_main_thread(move || {
        STATS.set_layer_colour_space(native::layer_colour_space(view));
    });
}

/// Snapshots every few seconds when `SPIKE_SNAPSHOT_DIR` is set.
fn take_snapshot(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    format: wgpu::TextureFormat,
    path: &Option<std::path::PathBuf>,
    frame_count: u64,
) -> Result<(), String> {
    match path {
        Some(path) if frame_count % 240 == 120 => snapshot(device, queue, texture, format, path),
        _ => Ok(()),
    }
}

/// The next surface texture, or `None` when the surface must be configured again first.
fn acquire(surface: &wgpu::Surface<'static>) -> Result<Option<wgpu::SurfaceTexture>, String> {
    match surface.get_current_texture() {
        Ok(frame) => Ok(Some(frame)),
        Err(wgpu::SurfaceError::Outdated | wgpu::SurfaceError::Lost | wgpu::SurfaceError::Timeout) => {
            Ok(None)
        }
        Err(error) => Err(error.to_string()),
    }
}

fn make_intermediate(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    (width, height): (u32, u32),
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pane preview"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}
