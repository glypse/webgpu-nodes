//! Textures the renderer makes, and the half-float conversions reading and
//! decoding them needs.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use player_plan::Format;

/// Identifies a texture for bind group caches; a texture id can be made again.
static NEXT_UID: AtomicU64 = AtomicU64::new(1);

/// A storage buffer the renderer holds.
#[derive(Clone)]
pub(crate) struct Buffer {
    pub uid: u64,
    pub buffer: wgpu::Buffer,
}

impl Buffer {
    pub(crate) fn new(device: &wgpu::Device, size: u32) -> Self {
        Self {
            uid: NEXT_UID.fetch_add(1, Ordering::Relaxed),
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("player buffer"),
                size: u64::from(size),
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
        }
    }
}

/// A texture the renderer holds: the whole texture for sampling, and its first
/// level for drawing into (the other levels are filled from it by mip generation).
#[derive(Clone)]
pub struct Texture {
    pub uid: u64,
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub first_level: wgpu::TextureView,
    /// A view of each mip level, the first level's at index 0.
    pub level_views: Vec<wgpu::TextureView>,
    /// The bind groups mip generation reads each level from (level `n` reads
    /// level `n - 1`), made on first use. Shared by the clones of the texture.
    pub mip_groups: Arc<OnceLock<Vec<wgpu::BindGroup>>>,
    /// The bind group presenting this texture reads it with, made on first use.
    pub present_group: Arc<OnceLock<wgpu::BindGroup>>,
    pub width: u32,
    pub height: u32,
    pub format: wgpu::TextureFormat,
    pub levels: u32,
}

impl Texture {
    pub fn new(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
        levels: u32,
    ) -> Self {
        Self::with_usage(device, width, height, format, levels, false)
    }

    /// A texture a compute pass writes as a storage texture, as well as one it's read or drawn as.
    pub fn with_usage(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
        levels: u32,
        storage: bool,
    ) -> Self {
        // COPY_SRC is always on: any texture can be read back, as the TypeScript
        // backend allows for the ones the plan marks.
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("player texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | if storage {
                    wgpu::TextureUsages::STORAGE_BINDING
                } else {
                    wgpu::TextureUsages::empty()
                },
            view_formats: &[],
            texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let level_views: Vec<wgpu::TextureView> = (0..levels)
            .map(|level| level_view(&texture, level))
            .collect();
        let first_level = level_views[0].clone();
        Self {
            uid: NEXT_UID.fetch_add(1, Ordering::Relaxed),
            texture,
            view,
            first_level,
            level_views,
            mip_groups: Arc::new(OnceLock::new()),
            present_group: Arc::new(OnceLock::new()),
            width,
            height,
            format,
            levels,
        }
    }
}

impl Texture {
    /// An `Rgba8Unorm` texture of an 8-bit sRGB image, whose view reads it as
    /// `Rgba8UnormSrgb`: the GPU decodes to linear as it samples, before it filters.
    /// It's only sampled, so it has no levels but the first to draw into.
    pub fn srgb_bytes(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("player image"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[wgpu::TextureFormat::Rgba8UnormSrgb],
            texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(wgpu::TextureFormat::Rgba8UnormSrgb),
            ..Default::default()
        });
        let first_level = level_view(&texture, 0);
        Self {
            uid: NEXT_UID.fetch_add(1, Ordering::Relaxed),
            texture,
            view,
            level_views: vec![first_level.clone()],
            first_level,
            mip_groups: Arc::new(OnceLock::new()),
            present_group: Arc::new(OnceLock::new()),
            width,
            height,
            format: wgpu::TextureFormat::Rgba8Unorm,
            levels: 1,
        }
    }
}

/// A view of one mip level.
pub fn level_view(texture: &wgpu::Texture, level: u32) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        base_mip_level: level,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

/// The wgpu format of a plan's format.
pub fn format_of(format: Format) -> wgpu::TextureFormat {
    match format {
        Format::Rgba16Float => wgpu::TextureFormat::Rgba16Float,
        Format::Rg16Float => wgpu::TextureFormat::Rg16Float,
        Format::R16Float => wgpu::TextureFormat::R16Float,
        Format::Rgba32Float => wgpu::TextureFormat::Rgba32Float,
        Format::Rg32Float => wgpu::TextureFormat::Rg32Float,
        Format::R32Float => wgpu::TextureFormat::R32Float,
        Format::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
        Format::Rgba32Uint => wgpu::TextureFormat::Rgba32Uint,
        Format::Rg32Uint => wgpu::TextureFormat::Rg32Uint,
        Format::R32Uint => wgpu::TextureFormat::R32Uint,
        Format::Rgba32Sint => wgpu::TextureFormat::Rgba32Sint,
        Format::Rg32Sint => wgpu::TextureFormat::Rg32Sint,
        Format::R32Sint => wgpu::TextureFormat::R32Sint,
    }
}

/// The IEEE 754 half-float bits of `value`, rounded to nearest even.
pub fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let man = bits & 0x007f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let half_exp = exp - 127 + 15;
    if half_exp >= 0x1f {
        return sign | 0x7c00;
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign;
        }
        let man = man | 0x0080_0000;
        let shift = (14 - half_exp) as u32;
        let mut half = (man >> shift) as u16;
        let rem = man & ((1 << shift) - 1);
        let halfway = 1 << (shift - 1);
        if rem > halfway || (rem == halfway && half & 1 == 1) {
            half += 1;
        }
        return sign | half;
    }
    let mut half = ((half_exp as u32) << 10 | man >> 13) as u16;
    let rem = man & 0x1fff;
    if rem > 0x1000 || (rem == 0x1000 && half & 1 == 1) {
        half += 1;
    }
    sign | half
}

/// The value of half-float bits.
pub fn f16_to_f32(half: u16) -> f32 {
    let sign = if half & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = (half >> 10) & 0x1f;
    let man = f32::from(half & 0x3ff);
    match exp {
        0 => sign * man * 2f32.powi(-24),
        0x1f if man == 0.0 => sign * f32::INFINITY,
        0x1f => f32::NAN,
        _ => sign * (1.0 + man / 1024.0) * 2f32.powi(i32::from(exp) - 15),
    }
}
