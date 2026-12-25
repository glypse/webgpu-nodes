//! The renderer: the device, the pipelines it makes from plans' programs (cached
//! across plans), the presentation and mip shaders, and reading pixels back.

use std::collections::HashMap;

use graph_math::color::{SRGB_TO_DISPLAY_P3, wgsl_mat3};
use player_core::player::ColourSpace;

use crate::error::Error;
use crate::media::Texels;
use crate::shader::{Address, Entries, Filter, PassShader, SampleType};
use crate::texture::{Texture, f16_to_f32, format_of};

/// Fills the mip levels after the first of a texture, each from the one before,
/// as the browser backend does: each texel is a weighted box of the four above it.
const MIPS_WGSL: &str = r#"
@group(0) @binding(0) var source: texture_2d<f32>;

@vertex
fn vertex_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let corner = vec2f(f32(index & 1u) * 4.0 - 1.0, f32(index >> 1u) * 4.0 - 1.0);
    return vec4f(corner, 0.0, 1.0);
}

fn axis_weights(i: i32, n: i32) -> vec3f {
    if (n == 1) { return vec3f(1.0, 0.0, 0.0); }
    if ((n & 1) == 0) { return vec3f(0.5, 0.5, 0.0); }
    let m = n / 2;
    return vec3f(f32(m - i), f32(m), f32(i + 1)) / f32(n);
}

@fragment
fn fragment_main(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let size = vec2i(textureDimensions(source));
    let texel = vec2i(position.xy);
    let wx = axis_weights(texel.x, size.x);
    let wy = axis_weights(texel.y, size.y);
    var sum = vec4f(0.0);
    for (var dy = 0; dy < 3; dy++) {
        for (var dx = 0; dx < 3; dx++) {
            let weight = wx[dx] * wy[dy];
            if (weight == 0.0) { continue; }
            let at = min(texel * 2 + vec2i(dx, dy), size - 1);
            sum += textureLoad(source, at, 0) * weight;
        }
    }
    return sum;
}
"#;

/// Turns the linear sRGB a program drew into a display encoding: Display P3
/// primaries when `display_p3`, the sRGB transfer curve, and premultiplied alpha
/// for a canvas. Exports keep straight alpha.
fn present_wgsl() -> String {
    format!(
        r#"
override display_p3: bool = false;
override premultiply: bool = true;

@group(0) @binding(0) var source: texture_2d<f32>;

const SRGB_TO_P3 = {matrix};

fn encode(c: vec3f) -> vec3f {{
    let v = max(c, vec3f(0.0));
    return select(1.055 * pow(v, vec3f(1.0 / 2.4)) - 0.055, v * 12.92, v <= vec3f(0.0031308));
}}

@vertex
fn present_vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {{
    let corner = vec2f(f32(index & 1u) * 4.0 - 1.0, f32(index >> 1u) * 4.0 - 1.0);
    return vec4f(corner, 0.0, 1.0);
}}

@fragment
fn present_fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {{
    let color = textureLoad(source, vec2u(position.xy), 0);
    var rgb = color.rgb;
    if (display_p3) {{
        rgb = SRGB_TO_P3 * rgb;
    }}
    rgb = encode(rgb);
    let alpha = clamp(color.a, 0.0, 1.0);
    if (premultiply) {{
        return vec4f(rgb * alpha, alpha);
    }}
    return vec4f(rgb, alpha);
}}
"#,
        matrix = wgsl_mat3(&SRGB_TO_DISPLAY_P3)
    )
}

/// A pipeline and the layout its bind groups use.
#[derive(Clone)]
pub struct Pipeline {
    pub pipeline: wgpu::RenderPipeline,
    pub layout: wgpu::BindGroupLayout,
}

#[derive(Clone)]
pub struct ComputePipeline {
    pub pipeline: wgpu::ComputePipeline,
    pub layout: wgpu::BindGroupLayout,
}

/// Owns the device and queue, the caches of what the plans need from them, and the
/// shaders the renderer itself draws with. One renderer draws any number of plans.
pub struct Renderer {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) empty: Texture,
    modules: HashMap<u64, wgpu::ShaderModule>,
    layouts: HashMap<u64, wgpu::BindGroupLayout>,
    pipelines: HashMap<(u64, Vec<wgpu::TextureFormat>), Pipeline>,
    compute_pipelines: HashMap<u64, ComputePipeline>,
    samplers: HashMap<(Filter, Address), wgpu::Sampler>,
    presents: HashMap<(wgpu::TextureFormat, bool, bool), Pipeline>,
    mips: HashMap<wgpu::TextureFormat, Pipeline>,
    /// By the value they hold, the buffers others are filled from.
    pub(crate) fills: HashMap<u32, wgpu::Buffer>,
    mips_module: wgpu::ShaderModule,
    mips_layout: wgpu::BindGroupLayout,
    present_module: wgpu::ShaderModule,
    present_layout: wgpu::BindGroupLayout,
}

impl Renderer {
    /// A renderer on an adapter with no window, for drawing offscreen.
    pub fn headless() -> Result<Self, Error> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .map_err(|e| Error::NoAdapter(e.to_string()))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("player-wgpu"),
            default_queue: wgpu::QueueDescriptor { label: None },
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .map_err(|e| Error::Device(e.to_string()))?;
        Ok(Self::from_device(device, queue))
    }

    /// A renderer on a device the caller made, such as a window's (with its surface).
    pub fn from_device(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let empty = Texture::new(&device, 1, 1, wgpu::TextureFormat::Rgba16Float, 1);
        queue.write_texture(
            empty.texture.as_image_copy(),
            &[0u8; 8],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(8),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let mips_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("player mips"),
            source: wgpu::ShaderSource::Wgsl(MIPS_WGSL.into()),
        });
        let present_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("player present"),
            source: wgpu::ShaderSource::Wgsl(present_wgsl().into()),
        });
        let mips_layout = sampled_layout(&device, SampleType::UnfilterableFloat);
        let present_layout = sampled_layout(&device, SampleType::UnfilterableFloat);
        Self {
            device,
            queue,
            empty,
            modules: HashMap::new(),
            layouts: HashMap::new(),
            pipelines: HashMap::new(),
            compute_pipelines: HashMap::new(),
            samplers: HashMap::new(),
            fills: HashMap::new(),
            presents: HashMap::new(),
            mips: HashMap::new(),
            mips_module,
            mips_layout,
            present_module,
            present_layout,
        }
    }

    /// A texture of a decoded image that programs read as linear: bytes through an
    /// sRGB view for an 8-bit image, half floats for a deeper one.
    pub(crate) fn upload_image(&self, image: &crate::media::Image) -> Texture {
        let (texture, bytes, bytes_per_texel) = match &image.texels {
            Texels::Srgb8(bytes) => (
                Texture::srgb_bytes(&self.device, image.width, image.height),
                bytes,
                4,
            ),
            Texels::Linear16F(bytes) => (
                Texture::new(
                    &self.device,
                    image.width,
                    image.height,
                    wgpu::TextureFormat::Rgba16Float,
                    1,
                ),
                bytes,
                8,
            ),
        };
        self.queue.write_texture(
            texture.texture.as_image_copy(),
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(image.width * bytes_per_texel),
                rows_per_image: Some(image.height),
            },
            wgpu::Extent3d {
                width: image.width,
                height: image.height,
                depth_or_array_layers: 1,
            },
        );
        texture
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// The largest texture side a plan's sizes may take on this device.
    pub fn max_dimension(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    pub(crate) fn module(&mut self, key: u64, code: &str) -> wgpu::ShaderModule {
        let device = &self.device;
        self.modules
            .entry(key)
            .or_insert_with(|| {
                device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("player program"),
                    source: wgpu::ShaderSource::Wgsl(code.into()),
                })
            })
            .clone()
    }

    /// The layout of what a program reads: its frame and value blocks, uniforms,
    /// textures, samplers and storage textures, visible to the stage that runs it.
    pub(crate) fn layout(&mut self, key: u64, shader: &PassShader) -> wgpu::BindGroupLayout {
        let device = &self.device;
        self.layouts
            .entry(key)
            .or_insert_with(|| {
                let (stage, storage) = match &shader.entries {
                    Entries::Render { .. } => (wgpu::ShaderStages::FRAGMENT, &[][..]),
                    Entries::Compute { storage, .. } => (wgpu::ShaderStages::COMPUTE, &storage[..]),
                };
                let block = |binding: u32, dynamic: bool, size: u32| wgpu::BindGroupLayoutEntry {
                    binding,
                    visibility: stage,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: dynamic,
                        min_binding_size: std::num::NonZeroU64::new(u64::from(size.max(16))),
                    },
                    count: None,
                };
                let mut entries = vec![
                    block(shader.frame.binding, true, shader.frame.size),
                    wgpu::BindGroupLayoutEntry {
                        binding: shader.uniforms.binding,
                        visibility: stage,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    block(shader.frame_values.binding, true, shader.frame_values.size),
                ];
                for texture in &shader.textures {
                    entries.push(wgpu::BindGroupLayoutEntry {
                        binding: texture.binding,
                        visibility: stage,
                        ty: wgpu::BindingType::Texture {
                            sample_type: sample_type(texture.sample_type),
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    });
                }
                for sampler in &shader.samplers {
                    entries.push(wgpu::BindGroupLayoutEntry {
                        binding: sampler.binding,
                        visibility: stage,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    });
                }
                for buffer in &shader.buffers {
                    entries.push(wgpu::BindGroupLayoutEntry {
                        binding: buffer.binding,
                        visibility: stage,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage {
                                read_only: !buffer.write,
                            },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    });
                }
                for written in storage {
                    entries.push(wgpu::BindGroupLayoutEntry {
                        binding: written.binding,
                        visibility: stage,
                        ty: wgpu::BindingType::StorageTexture {
                            access: wgpu::StorageTextureAccess::WriteOnly,
                            format: format_of(written.format),
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                        count: None,
                    });
                }
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("player program"),
                    entries: &entries,
                })
            })
            .clone()
    }

    /// The pipeline drawing `shader` into textures of `formats`.
    pub(crate) fn pipeline(
        &mut self,
        key: u64,
        shader: &PassShader,
        formats: &[wgpu::TextureFormat],
    ) -> Result<Pipeline, Error> {
        let cache_key = (key, formats.to_vec());
        if let Some(found) = self.pipelines.get(&cache_key) {
            return Ok(found.clone());
        }
        let Entries::Render { vertex, fragment } = &shader.entries else {
            return Err(Error::Plan(
                "a compute pass is dispatched, not drawn".into(),
            ));
        };
        let module = self.module(key, &shader.code);
        let layout = self.layout(key, shader);
        let pipeline_layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("player program"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
        let targets: Vec<Option<wgpu::ColorTargetState>> = formats
            .iter()
            .map(|&format| {
                Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })
            })
            .collect();
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("player program"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &targets,
                }),
                multiview_mask: None,
                cache: None,
            });
        let made = Pipeline { pipeline, layout };
        self.pipelines.insert(cache_key, made.clone());
        Ok(made)
    }

    /// The pipeline running the compute `shader`.
    pub(crate) fn compute_pipeline(
        &mut self,
        key: u64,
        shader: &PassShader,
    ) -> Result<ComputePipeline, Error> {
        if let Some(found) = self.compute_pipelines.get(&key) {
            return Ok(found.clone());
        }
        let Entries::Compute { entry, .. } = &shader.entries else {
            return Err(Error::Plan("a render pass is drawn, not dispatched".into()));
        };
        let module = self.module(key, &shader.code);
        let layout = self.layout(key, shader);
        let pipeline_layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("player compute"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
        let pipeline = self
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("player compute"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            });
        let made = ComputePipeline { pipeline, layout };
        self.compute_pipelines.insert(key, made.clone());
        Ok(made)
    }

    pub(crate) fn sampler(&mut self, filter: Filter, address: Address) -> wgpu::Sampler {
        let device = &self.device;
        self.samplers
            .entry((filter, address))
            .or_insert_with(|| {
                let mode = match address {
                    Address::Clamp => wgpu::AddressMode::ClampToEdge,
                    Address::Repeat => wgpu::AddressMode::Repeat,
                    Address::Mirror => wgpu::AddressMode::MirrorRepeat,
                };
                let filter_mode = match filter {
                    Filter::Linear => wgpu::FilterMode::Linear,
                    Filter::Nearest => wgpu::FilterMode::Nearest,
                };
                device.create_sampler(&wgpu::SamplerDescriptor {
                    address_mode_u: mode,
                    address_mode_v: mode,
                    mag_filter: filter_mode,
                    min_filter: filter_mode,
                    mipmap_filter: match filter_mode {
                        wgpu::FilterMode::Linear => wgpu::MipmapFilterMode::Linear,
                        _ => wgpu::MipmapFilterMode::Nearest,
                    },
                    ..Default::default()
                })
            })
            .clone()
    }

    /// The pipeline presenting a linear texture into `format`, encoded as the colour
    /// space asks, premultiplied when asked.
    pub(crate) fn present_pipeline(
        &mut self,
        format: wgpu::TextureFormat,
        colour: ColourSpace,
        premultiply: bool,
    ) -> Pipeline {
        let display_p3 = colour == ColourSpace::DisplayP3;
        let key = (format, display_p3, premultiply);
        if let Some(found) = self.presents.get(&key) {
            return found.clone();
        }
        let layout = self.present_layout.clone();
        let pipeline_layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("player present"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
        let constants = [
            ("display_p3", f64::from(u8::from(display_p3))),
            ("premultiply", f64::from(u8::from(premultiply))),
        ];
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("player present"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &self.present_module,
                    entry_point: Some("present_vertex"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &self.present_module,
                    entry_point: Some("present_fragment"),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &constants,
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
        let made = Pipeline { pipeline, layout };
        self.presents.insert(key, made.clone());
        made
    }

    pub(crate) fn mips_pipeline(&mut self, format: wgpu::TextureFormat) -> Pipeline {
        if let Some(found) = self.mips.get(&format) {
            return found.clone();
        }
        let layout = self.mips_layout.clone();
        let pipeline_layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("player mips"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("player mips"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &self.mips_module,
                    entry_point: Some("vertex_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &self.mips_module,
                    entry_point: Some("fragment_main"),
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
        let made = Pipeline { pipeline, layout };
        self.mips.insert(format, made.clone());
        made
    }

    /// The texels of a texture's first level, rows top down, as RGBA values. The texture must
    /// be of a float or an 8-bit unorm format, and must have been drawn and submitted.
    pub fn read_floats(&self, texture: &Texture) -> Result<Vec<f32>, Error> {
        let bytes = self.read_bytes(texture)?;
        let texel = bytes_per_texel(texture.format)?;
        let mut out = Vec::with_capacity(texture.width as usize * texture.height as usize * 4);
        for row in bytes.chunks_exact(texture.width as usize * texel) {
            match texture.format {
                wgpu::TextureFormat::Rgba32Float => out.extend(
                    row.as_chunks::<4>()
                        .0
                        .iter()
                        .map(|c| f32::from_le_bytes(*c)),
                ),
                wgpu::TextureFormat::Rgba16Float => out.extend(
                    row.as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| f16_to_f32(u16::from_le_bytes(*c))),
                ),
                wgpu::TextureFormat::Rgba8Unorm => {
                    out.extend(row.iter().map(|&b| f32::from(b) / 255.0))
                }
                other => {
                    return Err(Error::Readback(format!("{other:?} isn't read as floats")));
                }
            }
        }
        Ok(out)
    }

    /// The texels of a texture as straight-alpha 8-bit RGBA, rows top down.
    pub fn read_rgba8(&self, texture: &Texture) -> Result<Vec<u8>, Error> {
        if texture.format != wgpu::TextureFormat::Rgba8Unorm {
            return Err(Error::Readback(format!(
                "{:?} isn't read as 8-bit RGBA",
                texture.format
            )));
        }
        self.read_bytes(texture)
    }

    /// The bytes of a texture's first level, rows unpadded and top down.
    fn read_bytes(&self, texture: &Texture) -> Result<Vec<u8>, Error> {
        let texel = bytes_per_texel(texture.format)?;
        let row = texture.width as usize * texel;
        let padded = row.div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("player readback"),
            size: (padded * texture.height as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &texture.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded as u32),
                    rows_per_image: Some(texture.height),
                },
            },
            wgpu::Extent3d {
                width: texture.width,
                height: texture.height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));
        let (sender, receiver) = std::sync::mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| Error::Readback(e.to_string()))?;
        receiver
            .recv()
            .map_err(|e| Error::Readback(e.to_string()))?
            .map_err(|e| Error::Readback(e.to_string()))?;
        let mapped = buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|e| Error::Readback(e.to_string()))?;
        let mut out = Vec::with_capacity(row * texture.height as usize);
        for line in mapped.chunks_exact(padded).take(texture.height as usize) {
            out.extend_from_slice(&line[..row]);
        }
        drop(mapped);
        buffer.unmap();
        Ok(out)
    }
}

fn bytes_per_texel(format: wgpu::TextureFormat) -> Result<usize, Error> {
    match format {
        wgpu::TextureFormat::Rgba32Float => Ok(16),
        wgpu::TextureFormat::Rgba16Float => Ok(8),
        wgpu::TextureFormat::Rgba8Unorm => Ok(4),
        other => Err(Error::Readback(format!("{other:?} can't be read back"))),
    }
}

pub(crate) fn sample_type(sample: SampleType) -> wgpu::TextureSampleType {
    match sample {
        SampleType::Float => wgpu::TextureSampleType::Float { filterable: true },
        SampleType::UnfilterableFloat => wgpu::TextureSampleType::Float { filterable: false },
        SampleType::Sint => wgpu::TextureSampleType::Sint,
        SampleType::Uint => wgpu::TextureSampleType::Uint,
    }
}

fn sampled_layout(device: &wgpu::Device, sample: SampleType) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("player sampled"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: sample_type(sample),
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    })
}
