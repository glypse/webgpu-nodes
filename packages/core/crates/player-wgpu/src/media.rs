//! Images a plan reads, decoded the way the browser backend decodes them: sRGB
//! encoded, straight alpha. An 8-bit image stays bytes, which the GPU decodes as
//! it samples; a deeper one is decoded to linear half floats.

use graph_math::color::srgb_decode;

use crate::error::Error;
use crate::texture::f32_to_f16;

/// What an image's texels are.
pub enum Texels {
    /// sRGB-encoded RGBA bytes, rows top down: a texture sampled through an sRGB view.
    Srgb8(Vec<u8>),
    /// Linear RGBA half floats, rows top down, little-endian bytes.
    Linear16F(Vec<u8>),
}

/// A decoded image.
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub texels: Texels,
}

/// Decodes an image file. EXIF orientation is not applied (the browser applies it).
#[cfg(test)]
pub fn decode_image(bytes: &[u8]) -> Result<Image, String> {
    decode_flipped(bytes, false)
}

/// Decodes an image file, flipped horizontally when `mirror` is set: the picture a camera gives.
pub fn decode_flipped(bytes: &[u8], mirror: bool) -> Result<Image, String> {
    let mut decoded = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    if mirror {
        decoded = decoded.fliph();
    }
    let (width, height) = (decoded.width(), decoded.height());
    let color = decoded.color();
    let deep = color.bytes_per_pixel() / color.channel_count() > 1;
    let texels = if deep {
        let linear = |c: u16| f32_to_f16(srgb_decode(f64::from(c) / 65535.0) as f32);
        Texels::Linear16F(
            decoded
                .to_rgba16()
                .pixels()
                .flat_map(|p| {
                    let [r, g, b, a] = p.0;
                    [
                        linear(r),
                        linear(g),
                        linear(b),
                        f32_to_f16(f32::from(a) / 65535.0),
                    ]
                })
                .flat_map(u16::to_le_bytes)
                .collect(),
        )
    } else {
        Texels::Srgb8(decoded.to_rgba8().into_raw())
    };
    Ok(Image {
        width,
        height,
        texels,
    })
}

/// The error a media asset gives when its file can't be read.
pub fn media_error(asset: &str, reason: impl Into<String>) -> Error {
    Error::Media {
        asset: asset.to_owned(),
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

    use super::*;
    use crate::texture::f16_to_f32;

    fn png(color: ExtendedColorType, bytes: &[u8]) -> Vec<u8> {
        let mut file = Vec::new();
        PngEncoder::new(&mut file)
            .write_image(bytes, 1, 1, color)
            .unwrap();
        file
    }

    #[test]
    fn an_8_bit_image_stays_srgb_bytes() {
        let file = png(ExtendedColorType::Rgba8, &[10, 128, 255, 77]);
        let image = decode_image(&file).unwrap();
        let Texels::Srgb8(bytes) = image.texels else {
            panic!("an 8-bit image should stay bytes");
        };
        assert_eq!(bytes, [10, 128, 255, 77]);
    }

    #[test]
    fn a_16_bit_image_is_decoded_to_half_floats() {
        let samples: [u16; 4] = [257 * 10 + 128, 0, 65535, 65535];
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_ne_bytes()).collect();
        let image = decode_image(&png(ExtendedColorType::Rgba16, &bytes)).unwrap();
        let Texels::Linear16F(halves) = image.texels else {
            panic!("a 16-bit image should be decoded");
        };
        let first = f16_to_f32(u16::from_le_bytes([halves[0], halves[1]]));
        let expected = srgb_decode(f64::from(samples[0]) / 65535.0) as f32;
        assert!((first - expected).abs() < 1e-5, "{first} vs {expected}");
    }
}
