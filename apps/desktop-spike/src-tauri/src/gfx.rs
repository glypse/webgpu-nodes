//! The native preview: a wgpu device, a compiled `project.bin` and a frame loop that draws it
//! onto the surface the composition mode gives it. The main thread sets `LAYOUT` (see `native`);
//! the loop reads it every frame.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use player_core::player::{ColourSpace, FrameInputs, Present, PresentTo};
use player_wgpu::{FrameRequest, Project, Renderer};
use tauri::{AppHandle, WebviewWindow, Window};

use crate::mode::Mode;
use crate::native::{self, Child, LAYOUT, Layout};
use crate::stats::{Info, STATS, now_ms};

const PROJECT: &[u8] = include_bytes!("../../assets/project.bin");

/// The window or view the preview is drawn into.
pub enum Target {
    /// Mode A: the main window, under its transparent web view.
    Main(Box<WebviewWindow>),
    /// Mode B: the child view or window over the pane.
    Child(Child),
    /// Mode C: the renderer window.
    Renderer(Box<Window>),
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
            bind_group_layouts: &[Some(&layout)],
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
            color_space: wgpu::SurfaceColorSpace::Auto,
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
fn make_surface(
    instance: &wgpu::Instance,
    target: &Target,
) -> Result<wgpu::Surface<'static>, String> {
    match target {
        Target::Main(window) => native::window_surface(instance, window.as_ref()),
        Target::Renderer(window) => native::window_surface(instance, window.as_ref()),
        Target::Child(child) => child.surface(instance),
    }
}

/// The native view the preview draws into, as a pointer for the colour-space probe.
fn target_view(target: &Target) -> usize {
    match target {
        Target::Main(window) => native::view_pointer(window.as_ref()),
        Target::Renderer(window) => native::view_pointer(window.as_ref()),
        Target::Child(child) => child.view_pointer(),
    }
}

/// Starts the frame loop on its own thread. The loop runs until the app exits.
pub fn spawn(
    app: AppHandle,
    mode: Mode,
    target: Target,
    size_window: Option<Window>,
    descriptor: wgpu::InstanceDescriptor,
) {
    let spawned = std::thread::Builder::new()
        .name("preview-renderer".into())
        .spawn(move || {
            if let Err(message) = run(app, mode, target, size_window, descriptor) {
                eprintln!("preview renderer stopped: {message}");
                STATS.set_error(message);
            }
        });
    if let Err(error) = spawned {
        STATS.set_error(error.to_string());
    }
}

fn run(
    app: AppHandle,
    mode: Mode,
    target: Target,
    size_window: Option<Window>,
    descriptor: wgpu::InstanceDescriptor,
) -> Result<(), String> {
    let instance = wgpu::Instance::new(descriptor);
    // A child's surface is a bucket bigger than the need (modes A and B over the pane, and mode
    // C's content area), so a drag doesn't reconfigure the swapchain every frame: the child is
    // clipped (X11) or cropped (Wayland) to the need. The main window's and a renderer window's
    // own surfaces keep exact sizes.
    let child = match &target {
        Target::Child(child) => Some(*child),
        _ => None,
    };
    // Mode C's Wayland child covers the renderer's content area, whose size is the need. An X11
    // child is sized from the window like the renderer's own surface.
    let content_child = match &target {
        Target::Child(child @ Child::Wayland(_)) if mode == Mode::C => Some(*child),
        _ => None,
    };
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
        apply_limit_buckets: false,
    }))
    .map_err(|e| format!("no adapter for the surface: {e}"))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("desktop-spike"),
        required_features: wgpu::Features::empty(),
        required_limits: adapter.limits(),
        default_queue: wgpu::QueueDescriptor { label: None },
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
    // The player's present pass encodes sRGB itself, so the surface must not encode again:
    // prefer a non-sRGB format.
    let format = caps
        .formats
        .iter()
        .copied()
        .find(|f| {
            !matches!(
                f,
                wgpu::TextureFormat::Rgba8UnormSrgb | wgpu::TextureFormat::Bgra8UnormSrgb
            )
        })
        .or_else(|| caps.formats.first().copied())
        .ok_or("the surface has no formats")?;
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
        .compile(
            project
                .plan_input(HashMap::new())
                .map_err(|e| e.to_string())?,
        )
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
        surface_scale: 0.0,
        page_inset_pt: 0.0,
        colour: format!("{colour:?}"),
        note: format!("mode {mode:?}"),
    });

    let start = Instant::now();
    let log_every_second = std::env::var_os("SPIKE_LOG").is_some();
    let snapshot_path = std::env::var_os("SPIKE_SNAPSHOT_DIR").map(|dir| {
        std::path::PathBuf::from(dir)
            .join(format!("mode-{}.png", format!("{mode:?}").to_lowercase()))
    });
    let surface_format_label = format!("{format:?}");
    let mut frame_count: u64 = 0;
    let mut described = false;
    let mut last_start: Option<Instant> = None;
    let mut configured: Option<(u32, u32)> = None;
    let mut surface_size: (u32, u32) = (0, 0);
    let mut intermediate: Option<((u32, u32), wgpu::Texture)> = None;
    let mut last_error: Option<String> = None;

    loop {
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

        if log_every_second && frame_count.is_multiple_of(120) {
            let snapshot = STATS.snapshot(f64::MAX);
            eprintln!(
                "[spike] mode {mode:?} frames {frame_count} p50 {:?} ms p95 {:?} ms surface {} {} layer {} page inset {} pt",
                snapshot.frame_p50_ms,
                snapshot.frame_p95_ms,
                surface_format_label,
                snapshot.info.alpha_mode,
                snapshot.info.layer_colour_space,
                snapshot.info.page_inset_pt,
            );
        }
        frame_count += 1;

        let layout = *LAYOUT.lock().unwrap_or_else(|e| e.into_inner());
        let dpr = if layout.dpr > 0.0 { layout.dpr } else { 1.0 };
        // The pixel scale the surface is sized at: a Wayland child's preferred fractional scale
        // when the compositor has sent one, else the page's device pixel ratio (modes A and B)
        // or the renderer window's scale (mode C).
        let (size, scale) = match mode {
            Mode::C => {
                let window = size_window
                    .as_ref()
                    .ok_or("mode C has no renderer window")?;
                match content_child {
                    // Wayland: the subsurface covers the content below the header bar, so the
                    // need is that area, in device pixels.
                    Some(child) => {
                        let scale = match native::pixel_scale(child) {
                            Some(scale) => scale,
                            None => window.scale_factor().map_err(|e| e.to_string())?,
                        };
                        let (w, h) = child.size();
                        ((physical(w, scale), physical(h, scale)), scale)
                    }
                    None => {
                        let size = window.inner_size().map_err(|e| e.to_string())?;
                        let scale = window.scale_factor().map_err(|e| e.to_string())?;
                        ((size.width, size.height), scale)
                    }
                }
            }
            Mode::A | Mode::B => {
                let scale = child.and_then(native::pixel_scale).unwrap_or(dpr);
                (
                    (
                        physical(layout.surface.0, scale),
                        physical(layout.surface.1, scale),
                    ),
                    scale,
                )
            }
        };
        if size.0 == 0 || size.1 == 0 {
            std::thread::sleep(Duration::from_millis(16));
            continue;
        }
        // The swapchain may be bigger than the need: it is the bucket, and the frame is drawn in
        // the need's region of it (and cropped on Wayland, `set_crop`, before each present).
        let target_size = if child.is_some() {
            bucket(size, surface_size)
        } else {
            size
        };
        if let Some(child) = child {
            child.fit(size, target_size);
        }
        if configured != Some(target_size) {
            let t = Instant::now();
            configure(&surface, &device, format, alpha_mode, target_size, usage);
            slow("configure", t, target_size);
            STATS.configured(t.elapsed().as_secs_f64() * 1000.0);
            configured = Some(target_size);
            surface_size = target_size;
            describe_layer(&app, view, &mut described);
        }
        // The drawn size, not the bucket.
        STATS.set_surface_px(size);
        STATS.set_surface_scale(scale);

        // Mode A draws its pane through an intermediate texture; a child in mode B draws the
        // whole child the same way, so the blit fills the region the need covers.
        if matches!(mode, Mode::A) || child.is_some() {
            let region = match mode {
                Mode::A => pane_pixels(&layout, scale, size),
                _ => PanePixels {
                    x: 0,
                    y: 0,
                    size,
                },
            };
            if intermediate.as_ref().map(|(s, _)| *s) != Some(region.size) {
                intermediate = Some((
                    region.size,
                    make_intermediate(&device, format, region.size),
                ));
            }
            let Some((_, texture)) = intermediate.as_ref() else {
                return Err("no intermediate texture".into());
            };
            let drawn = renderer.draw(
                &mut plan,
                FrameRequest {
                    inputs,
                    canvas: region.size,
                    colour,
                    present,
                    exact_media: false,
                    surface: Some(texture),
                },
            );
            if let Err(error) = drawn {
                report(&mut last_error, error.to_string());
                std::thread::sleep(Duration::from_millis(16));
                continue;
            }
            let Some(frame) = acquire(&surface, &mut configured)? else {
                continue;
            };
            let surface_view = frame.texture.create_view(&Default::default());
            let source = texture.create_view(&Default::default());
            let mut encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            blit.encode(
                &device,
                &mut encoder,
                &source,
                &surface_view,
                region.viewport(),
            );
            queue.submit([encoder.finish()]);
            take_snapshot(
                &device,
                &queue,
                &frame.texture,
                format,
                &snapshot_path,
                frame_count,
            )?;
            if let Some(child) = child {
                child.set_crop(size.0, size.1);
            }
            queue.present(frame);
        } else {
            {
                let t = Instant::now();
                let Some(frame) = acquire(&surface, &mut configured)? else {
                    continue;
                };
                slow("acquire", t, size);
                let t = Instant::now();
                let drawn = renderer.draw(
                    &mut plan,
                    FrameRequest {
                        inputs,
                        canvas: size,
                        colour,
                        present,
                        exact_media: false,
                        surface: Some(&frame.texture),
                    },
                );
                slow("draw", t, size);
                if let Err(error) = drawn {
                    report(&mut last_error, error.to_string());
                    std::thread::sleep(Duration::from_millis(16));
                    continue;
                }
                take_snapshot(
                    &device,
                    &queue,
                    &frame.texture,
                    format,
                    &snapshot_path,
                    frame_count,
                )?;
                queue.present(frame);
            }
        }
    }
}

/// The swapchain size for a needed size on Wayland. Each dimension is rounded up to a multiple of
/// `BUCKET` px. The previous size is kept while it covers the need and is at most `SLACK` px
/// bigger in that dimension, so small drags don't reconfigure.
fn bucket(need: (u32, u32), previous: (u32, u32)) -> (u32, u32) {
    const BUCKET: u32 = 256;
    const SLACK: u32 = 512;
    let dim = |need: u32, previous: u32| {
        if previous >= need && previous - need <= SLACK {
            previous
        } else {
            need.next_multiple_of(BUCKET)
        }
    };
    (dim(need.0, previous.0), dim(need.1, previous.1))
}

/// The pane in surface pixels: its size, and the viewport the blit draws into, clamped to the
/// surface so a pane that is momentarily outside it can't ask for an invalid viewport.
struct PanePixels {
    x: u32,
    y: u32,
    size: (u32, u32),
}

impl PanePixels {
    fn viewport(&self) -> (f32, f32, f32, f32) {
        (
            self.x as f32,
            self.y as f32,
            self.size.0 as f32,
            self.size.1 as f32,
        )
    }
}

fn pane_pixels(layout: &Layout, scale: f64, (surface_w, surface_h): (u32, u32)) -> PanePixels {
    let x = physical(layout.pane.x, scale).min(surface_w.saturating_sub(1));
    let y = physical(layout.pane.y, scale).min(surface_h.saturating_sub(1));
    let w = physical(layout.pane.w, scale).max(1).min(surface_w - x);
    let h = physical(layout.pane.h, scale).max(1).min(surface_h - y);
    PanePixels { x, y, size: (w, h) }
}

/// Records a frame error for the overlay, and logs it when it changes so a repeating error is
/// not printed every frame.
fn report(last: &mut Option<String>, message: String) {
    if last.as_deref() != Some(message.as_str()) {
        eprintln!("preview frame error: {message}");
        STATS.set_error(message.clone());
        *last = Some(message);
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
    rx.recv()
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let data = slice.get_mapped_range().map_err(|e| e.to_string())?;
    let bgra = matches!(
        format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    );
    let mut rgba = Vec::with_capacity((size.width * size.height * 4) as usize);
    for row in data
        .chunks(bytes_per_row as usize)
        .take(size.height as usize)
    {
        for pixel in row[..(size.width * 4) as usize].as_chunks::<4>().0 {
            if bgra {
                rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
            } else {
                rgba.extend_from_slice(pixel);
            }
        }
    }
    drop(data);
    buffer.unmap();
    image::save_buffer(
        path,
        &rgba,
        size.width,
        size.height,
        image::ColorType::Rgba8,
    )
    .map_err(|e| e.to_string())
}

/// Reads the view's layer colour space once wgpu has made the layer a Metal layer.
fn describe_layer(app: &AppHandle, view: usize, described: &mut bool) {
    if *described {
        return;
    }
    *described = true;
    if view == 0 {
        return;
    }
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

/// Logs a frame step that took longer than 25 ms, with `SPIKE_LOG` set.
fn slow(step: &str, since: Instant, size: (u32, u32)) {
    let ms = since.elapsed().as_secs_f64() * 1000.0;
    if ms > 25.0 && std::env::var_os("SPIKE_LOG").is_some() {
        eprintln!("[spike] slow {step}: {ms:.1} ms at {}x{}", size.0, size.1);
    }
}

/// The next surface texture. When the surface has to be configured again, `configured` is
/// cleared and `None` returned; the caller skips this frame and the loop configures it.
fn acquire(
    surface: &wgpu::Surface<'static>,
    configured: &mut Option<(u32, u32)>,
) -> Result<Option<wgpu::SurfaceTexture>, String> {
    match surface.get_current_texture() {
        wgpu::CurrentSurfaceTexture::Success(frame) => Ok(Some(frame)),
        wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
            // Presented as it is; the surface is rebuilt on the next frame.
            *configured = None;
            Ok(Some(frame))
        }
        wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
            *configured = None;
            Ok(None)
        }
        wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => Ok(None),
        wgpu::CurrentSurfaceTexture::Validation => {
            Err("validation error while acquiring the surface texture".into())
        }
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
        texture_binding_view_dimension: None,
    })
}
