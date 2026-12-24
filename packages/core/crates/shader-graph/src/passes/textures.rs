//! Texture formats and sizes: what a pass draws into and what shaders read.

use player_plan::round_up_size;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::frame::FrameRef;
use crate::types::ScalarKind;

/// The formats a texture of a program can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, ts_rs::TS)]
pub enum TextureFormat {
    #[ts(rename = "rgba16float")]
    Rgba16Float,
    #[ts(rename = "rg16float")]
    Rg16Float,
    #[ts(rename = "r16float")]
    R16Float,
    #[ts(rename = "rgba32float")]
    Rgba32Float,
    #[ts(rename = "rg32float")]
    Rg32Float,
    #[ts(rename = "r32float")]
    R32Float,
    #[ts(rename = "rgba8unorm")]
    Rgba8Unorm,
    #[ts(rename = "rgba32uint")]
    Rgba32Uint,
    #[ts(rename = "rg32uint")]
    Rg32Uint,
    #[ts(rename = "r32uint")]
    R32Uint,
    #[ts(rename = "rgba32sint")]
    Rgba32Sint,
    #[ts(rename = "rg32sint")]
    Rg32Sint,
    #[ts(rename = "r32sint")]
    R32Sint,
}

impl Serialize for TextureFormat {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.id())
    }
}

impl<'de> Deserialize<'de> for TextureFormat {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::from_id(&name)
            .ok_or_else(|| D::Error::custom(format!("is not a texture format: \"{name}\"")))
    }
}

impl schemars::JsonSchema for TextureFormat {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "TextureFormat".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let ids: Vec<&str> = Self::ALL.iter().map(|f| f.id()).collect();
        schemars::json_schema!({ "type": "string", "enum": ids })
    }
}

impl TextureFormat {
    pub const ALL: [TextureFormat; 13] = [
        Self::Rgba16Float,
        Self::Rg16Float,
        Self::R16Float,
        Self::Rgba32Float,
        Self::Rg32Float,
        Self::R32Float,
        Self::Rgba8Unorm,
        Self::Rgba32Uint,
        Self::Rg32Uint,
        Self::R32Uint,
        Self::Rgba32Sint,
        Self::Rg32Sint,
        Self::R32Sint,
    ];

    /// The format's identifier, as saved files and WebGPU spell it.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Rgba16Float => "rgba16float",
            Self::Rg16Float => "rg16float",
            Self::R16Float => "r16float",
            Self::Rgba32Float => "rgba32float",
            Self::Rg32Float => "rg32float",
            Self::R32Float => "r32float",
            Self::Rgba8Unorm => "rgba8unorm",
            Self::Rgba32Uint => "rgba32uint",
            Self::Rg32Uint => "rg32uint",
            Self::R32Uint => "r32uint",
            Self::Rgba32Sint => "rgba32sint",
            Self::Rg32Sint => "rg32sint",
            Self::R32Sint => "r32sint",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.id() == id)
    }

    /// The format with `channels` components (1, 2 or more for four) of `scalar`'s kind, 32 bits each.
    pub const fn of_scalar(scalar: ScalarKind, channels: usize) -> Self {
        match (scalar, channels) {
            (ScalarKind::F32, 1) => Self::R32Float,
            (ScalarKind::F32, 2) => Self::Rg32Float,
            (ScalarKind::F32, _) => Self::Rgba32Float,
            (ScalarKind::I32, 1) => Self::R32Sint,
            (ScalarKind::I32, 2) => Self::Rg32Sint,
            (ScalarKind::I32, _) => Self::Rgba32Sint,
            (_, 1) => Self::R32Uint,
            (_, 2) => Self::Rg32Uint,
            (_, _) => Self::Rgba32Uint,
        }
    }

    /// The scalar a format's texels are read and written as.
    pub const fn scalar(self) -> ScalarKind {
        match self {
            Self::Rgba32Sint | Self::Rg32Sint | Self::R32Sint => ScalarKind::I32,
            Self::Rgba32Uint | Self::Rg32Uint | Self::R32Uint => ScalarKind::U32,
            _ => ScalarKind::F32,
        }
    }

    /// How many components its texels have.
    pub const fn channels(self) -> usize {
        match self {
            Self::Rgba16Float
            | Self::Rgba32Float
            | Self::Rgba8Unorm
            | Self::Rgba32Uint
            | Self::Rgba32Sint => 4,
            Self::Rg16Float | Self::Rg32Float | Self::Rg32Uint | Self::Rg32Sint => 2,
            _ => 1,
        }
    }

    /// The bytes a texel takes: among a pass's colour attachments, and in memory.
    pub const fn texel_bytes(self) -> u32 {
        let bytes = match self {
            Self::Rgba16Float | Self::Rg16Float | Self::R16Float => 2,
            Self::Rgba8Unorm => 1,
            _ => 4,
        };
        self.channels() as u32 * bytes
    }

    /// Whether linear filtering reads it. 32-bit floats aren't without the
    /// optional `float32-filterable` feature, which codegen can't count on.
    pub const fn is_filterable(self) -> bool {
        matches!(
            self,
            Self::Rgba16Float | Self::Rg16Float | Self::R16Float | Self::Rgba8Unorm
        )
    }

    pub const fn sample_type(self) -> TextureSampleType {
        match self.scalar() {
            ScalarKind::I32 => TextureSampleType::Sint,
            ScalarKind::U32 => TextureSampleType::Uint,
            _ if self.is_filterable() => TextureSampleType::Float,
            _ => TextureSampleType::UnfilterableFloat,
        }
    }

    /// Whether it can have mip levels: integers can't be averaged.
    pub const fn can_mip(self) -> bool {
        matches!(self.scalar(), ScalarKind::F32)
    }

    /// Whether a compute pass can write it as a storage texture. The half
    /// floats of one and two channels can't.
    pub const fn is_storage(self) -> bool {
        !matches!(self, Self::Rg16Float | Self::R16Float)
    }

    /// Whether a pass can draw into it. Every format can, without blending.
    pub const fn is_renderable(self) -> bool {
        true
    }
}

/// What a texture of any format is read as by a shader.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureSampleType {
    Float,
    UnfilterableFloat,
    Sint,
    Uint,
}

impl TextureSampleType {
    /// The scalar a `texture_2d` of this type is declared over.
    pub const fn texel_scalar(self) -> &'static str {
        match self {
            Self::Sint => "i32",
            Self::Uint => "u32",
            _ => "f32",
        }
    }
}

/// A size in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

/// What a scale is relative to: the canvas or another resource's size.
#[derive(Clone, Debug, PartialEq)]
pub enum SizeBase {
    Canvas,
    Resource(String),
}

/// A frame value as plans carry it: a literal, or a value of the plan's frame program.
#[derive(Clone, Debug, PartialEq)]
pub enum FrameArg {
    Literal(f64),
    Frame(FrameRef),
}

impl From<f64> for FrameArg {
    fn from(n: f64) -> Self {
        Self::Literal(n)
    }
}

/// A size: a scale of the canvas or of another resource, or pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum TextureSize {
    Scale { scale: FrameArg, of: SizeBase },
    Pixels { width: FrameArg, height: FrameArg },
}

/// The canvas' own size.
pub const CANVAS_SIZE: TextureSize = TextureSize::Scale {
    scale: FrameArg::Literal(1.0),
    of: SizeBase::Canvas,
};

/// How many levels a full mip chain of a texture of this size has.
pub fn mip_level_count(size: Size) -> u32 {
    size.width.max(size.height).max(1).ilog2() + 1
}

/// The texels of an axis of `size` texels that texel `i` of the next, half
/// as large, level takes: a first texel and one weight for it and each after,
/// which sum to one. An odd size, 2m + 1, takes three texels for each, the
/// outer two partly. The runtime's mip shader averages with these weights.
#[derive(Clone, Debug, PartialEq)]
pub struct MipWeights {
    pub first: u32,
    pub weights: Vec<f64>,
}

pub fn mip_weights(size: u32, i: u32) -> MipWeights {
    if size == 1 {
        return MipWeights {
            first: 0,
            weights: vec![1.0],
        };
    }
    if size.is_multiple_of(2) {
        return MipWeights {
            first: 2 * i,
            weights: vec![0.5, 0.5],
        };
    }
    let m = f64::from((size - 1) / 2);
    let total = f64::from(size);
    let first = 2 * i;
    let i = f64::from(i);
    MipWeights {
        first,
        weights: vec![(m - i) / total, m / total, (i + 1.0) / total],
    }
}

/// Why a size can't be resolved to pixels.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum SizeError {
    #[error("A size reads a frame value, but none were computed.")]
    NoFrameValues,
    #[error("Unknown resource \"{0}\" in a size.")]
    UnknownResource(String),
    #[error("A size is not a number.")]
    NotANumber,
}

/// What sizes are resolved against.
pub struct SizeEnv<'a> {
    pub canvas: Size,
    /// The current size of a resource, which must already be known.
    pub resource: &'a dyn Fn(&str) -> Option<Size>,
    /// The device's `maxTextureDimension2D`.
    pub max_dimension: u32,
    /// The value of a frame program's output, which sizes made of frame values need.
    pub frame: Option<&'a dyn Fn(&FrameRef) -> f64>,
}

/// Rounds up with [`round_up_size`] and clamps to
/// `[1, max]`: a size is never empty, nor past the device's limit.
fn pixels(value: f64, max: u32) -> Result<u32, SizeError> {
    if value.is_nan() {
        return Err(SizeError::NotANumber);
    }
    Ok(round_up_size(value).max(1.0).min(f64::from(max)) as u32)
}

/// The size in pixels: `max(1, ceil(dimension * scale))`, so every texel is
/// covered (a 1001-pixel side has 126 blocks of 8), clamped to the device's
/// limit. A scale of a resource that isn't known is an error, not the canvas'.
pub fn resolve_size(size: &TextureSize, env: &SizeEnv) -> Result<Size, SizeError> {
    let arg = |value: &FrameArg| -> Result<f64, SizeError> {
        match value {
            FrameArg::Literal(n) => Ok(*n),
            FrameArg::Frame(frame) => env
                .frame
                .map(|read| read(frame))
                .ok_or(SizeError::NoFrameValues),
        }
    };
    match size {
        TextureSize::Pixels { width, height } => Ok(Size::new(
            pixels(arg(width)?, env.max_dimension)?,
            pixels(arg(height)?, env.max_dimension)?,
        )),
        TextureSize::Scale { scale, of } => {
            let scale = arg(scale)?;
            let base = match of {
                SizeBase::Canvas => env.canvas,
                SizeBase::Resource(id) => {
                    (env.resource)(id).ok_or_else(|| SizeError::UnknownResource(id.clone()))?
                }
            };
            Ok(Size::new(
                pixels(f64::from(base.width) * scale, env.max_dimension)?,
                pixels(f64::from(base.height) * scale, env.max_dimension)?,
            ))
        }
    }
}

/// Whether two frame arguments are the same literal or the same value of the frame program.
pub fn same_arg(a: &FrameArg, b: &FrameArg) -> bool {
    match (a, b) {
        (FrameArg::Literal(x), FrameArg::Literal(y)) => x == y,
        (FrameArg::Frame(x), FrameArg::Frame(y)) => {
            x.step == y.step
                && x.output == y.output
                && x.component.unwrap_or(0) == y.component.unwrap_or(0)
        }
        _ => false,
    }
}

/// Whether two sizes are provably the same. Only equality it can see: the same
/// base with the same scale, or the same pixels.
pub fn same_size(a: &TextureSize, b: &TextureSize) -> bool {
    match (a, b) {
        (
            TextureSize::Pixels {
                width: aw,
                height: ah,
            },
            TextureSize::Pixels {
                width: bw,
                height: bh,
            },
        ) => same_arg(aw, bw) && same_arg(ah, bh),
        (
            TextureSize::Scale {
                scale: a_scale,
                of: a_of,
            },
            TextureSize::Scale {
                scale: b_scale,
                of: b_of,
            },
        ) => a_of == b_of && same_arg(a_scale, b_scale),
        _ => false,
    }
}

/// Whether `size` is the canvas' own.
pub fn is_canvas_size(size: &TextureSize) -> bool {
    matches!(
        size,
        TextureSize::Scale {
            scale: FrameArg::Literal(s),
            of: SizeBase::Canvas,
        } if *s == 1.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENV: SizeEnv = SizeEnv {
        canvas: Size::new(1001, 500),
        resource: &|_| None,
        max_dimension: 8192,
        frame: None,
    };

    fn resolved(size: &TextureSize, env: &SizeEnv) -> Size {
        resolve_size(size, env).expect("the size resolves")
    }

    #[test]
    fn whole_numbers_stay_exact_and_float_error_rounds_away() {
        for (value, size) in [
            (1000.0 * 0.1, 100),
            (1000.0 * f64::from(0.1_f32), 100),
            (f64::from(2_073_600.0_f32), 2_073_600),
            (33_554_432.0, 33_554_432),
            (2_073_600.5, 2_073_601),
            (100.5, 101),
        ] {
            assert_eq!(pixels(value, u32::MAX), Ok(size), "{value}");
        }
    }

    #[test]
    fn scales_round_up() {
        let half = TextureSize::Scale {
            scale: 0.5.into(),
            of: SizeBase::Canvas,
        };
        assert_eq!(resolved(&half, &ENV), Size::new(501, 250));
        let eighth = TextureSize::Scale {
            scale: (1.0 / 8.0).into(),
            of: SizeBase::Canvas,
        };
        assert_eq!(resolved(&eighth, &ENV), Size::new(126, 63));
    }

    #[test]
    fn inexact_products_round_to_their_intent() {
        let tenth = TextureSize::Scale {
            scale: 0.1.into(),
            of: SizeBase::Canvas,
        };
        let env = SizeEnv {
            canvas: Size::new(1000, 30),
            ..ENV
        };
        assert_eq!(resolved(&tenth, &env), Size::new(100, 3));
    }

    #[test]
    fn sizes_are_never_empty_nor_past_the_device() {
        let zero = TextureSize::Scale {
            scale: 0.0.into(),
            of: SizeBase::Canvas,
        };
        assert_eq!(resolved(&zero, &ENV), Size::new(1, 1));
        let huge = TextureSize::Pixels {
            width: 100_000.0.into(),
            height: (-3.0).into(),
        };
        assert_eq!(resolved(&huge, &ENV), Size::new(8192, 1));
    }

    #[test]
    fn scales_follow_resources() {
        let size = TextureSize::Scale {
            scale: 2.0.into(),
            of: SizeBase::Resource("a".into()),
        };
        let env = SizeEnv {
            resource: &|id| (id == "a").then_some(Size::new(10, 20)),
            ..ENV
        };
        assert_eq!(resolved(&size, &env), Size::new(20, 40));
    }

    #[test]
    fn an_unknown_resource_or_missing_frame_value_is_an_error() {
        let size = TextureSize::Scale {
            scale: 0.5.into(),
            of: SizeBase::Resource("gone".into()),
        };
        assert!(resolve_size(&size, &ENV).is_err());
        let framed = TextureSize::Pixels {
            width: FrameArg::Frame(FrameRef {
                step: 0,
                output: "w".into(),
                component: None,
            }),
            height: 1.0.into(),
        };
        assert_eq!(resolve_size(&framed, &ENV), Err(SizeError::NoFrameValues));
    }

    #[test]
    fn same_size_proves_only_the_equality_it_sees() {
        let canvas = CANVAS_SIZE;
        let half = TextureSize::Scale {
            scale: 0.5.into(),
            of: SizeBase::Canvas,
        };
        assert!(same_size(
            &canvas,
            &TextureSize::Scale {
                scale: 1.0.into(),
                of: SizeBase::Canvas,
            }
        ));
        assert!(!same_size(&canvas, &half));
        assert!(same_size(&half, &half.clone()));
        let of = |resource: &str| TextureSize::Scale {
            scale: 1.0.into(),
            of: SizeBase::Resource(resource.into()),
        };
        assert!(same_size(&of("a"), &of("a")));
        assert!(!same_size(&of("a"), &of("b")));
        assert!(!same_size(&of("a"), &canvas));
        let pixels = TextureSize::Pixels {
            width: 4.0.into(),
            height: 2.0.into(),
        };
        assert!(same_size(&pixels, &pixels.clone()));
        assert!(!same_size(
            &pixels,
            &TextureSize::Pixels {
                width: 4.0.into(),
                height: 3.0.into(),
            }
        ));
        assert!(!same_size(&pixels, &canvas));
        assert!(is_canvas_size(&canvas));
        assert!(!is_canvas_size(&half));
    }

    #[test]
    fn mip_weights_sum_to_one_over_the_texels_they_take() {
        for size in [2u32, 3, 5, 8, 9] {
            let next = size.div_ceil(2);
            for i in 0..next {
                let w = mip_weights(size, i);
                assert!((w.weights.iter().sum::<f64>() - 1.0).abs() < 1e-12);
                assert_eq!(w.first, 2 * i);
            }
        }
        assert_eq!(mip_weights(1, 0).weights, vec![1.0]);
        assert_eq!(mip_weights(4, 1).weights, vec![0.5, 0.5]);
        let odd = mip_weights(5, 1);
        assert_eq!(odd.first, 2);
        assert_eq!(odd.weights, vec![1.0 / 5.0, 2.0 / 5.0, 2.0 / 5.0]);
    }

    #[test]
    fn storage_and_render_queries() {
        let storage: Vec<bool> = TextureFormat::ALL.iter().map(|f| f.is_storage()).collect();
        assert!(!storage[1], "rg16float");
        assert!(!storage[2], "r16float");
        assert!(storage[0] && storage[3]);
        assert!(TextureFormat::ALL.iter().all(|f| f.is_renderable()));
    }

    #[test]
    fn mip_chains_reach_one_pixel() {
        assert_eq!(mip_level_count(Size::new(1, 1)), 1);
        assert_eq!(mip_level_count(Size::new(256, 100)), 9);
        assert_eq!(mip_level_count(Size::new(255, 255)), 8);
    }

    #[test]
    fn formats_round_trip_and_know_their_texels() {
        for f in TextureFormat::ALL {
            assert_eq!(TextureFormat::from_id(f.id()), Some(f));
        }
        assert_eq!(TextureFormat::Rgba16Float.texel_bytes(), 8);
        assert_eq!(
            TextureFormat::R32Uint.sample_type(),
            TextureSampleType::Uint
        );
        assert_eq!(
            TextureFormat::Rgba32Float.sample_type(),
            TextureSampleType::UnfilterableFloat
        );
        assert!(!TextureFormat::R32Sint.can_mip());
    }
}
