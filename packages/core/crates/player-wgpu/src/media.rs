//! Images a plan reads, decoded the way the browser backend decodes them: sRGB
//! encoded, straight alpha, uploaded linear as half floats.

use graph_math::color::srgb_decode;

use crate::error::Error;
use crate::texture::f32_to_f16;

/// An image as linear RGBA half floats, rows top down, little-endian bytes.
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba16f: Vec<u8>,
}

/// Decodes an image file. EXIF orientation is not applied (the browser applies it).
pub fn decode_image(bytes: &[u8]) -> Result<Image, String> {
    let decoded = image::load_from_memory(bytes)
        .map_err(|e| e.to_string())?
        .to_rgba8();
    let (width, height) = decoded.dimensions();
    let rgba16f = decoded
        .pixels()
        .flat_map(|p| {
            let [r, g, b, a] = p.0;
            let linear = |c: u8| f32_to_f16(srgb_decode(f64::from(c) / 255.0) as f32);
            [
                linear(r),
                linear(g),
                linear(b),
                f32_to_f16(f32::from(a) / 255.0),
            ]
        })
        .flat_map(u16::to_le_bytes)
        .collect();
    Ok(Image {
        width,
        height,
        rgba16f,
    })
}

/// The error a media asset gives when its file can't be read.
pub fn media_error(asset: &str, reason: impl Into<String>) -> Error {
    Error::Media {
        asset: asset.to_owned(),
        reason: reason.into(),
    }
}
