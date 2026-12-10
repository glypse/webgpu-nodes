//! Colour conversions for the editors' pickers, which call them per pointer
//! move, so they take and return numbers and `Float32Array`s rather than JSON.

use graph_math::color::{self, ColorSpace, Hsv, Lch, Rgb, Rgba};
use wasm_bindgen::prelude::*;

fn js_error(message: impl std::fmt::Display) -> JsError {
    JsError::new(&message.to_string())
}

fn space_arg(space: &str) -> Result<ColorSpace, JsError> {
    match space {
        "srgb" => Ok(ColorSpace::Srgb),
        "display-p3" => Ok(ColorSpace::DisplayP3),
        other => Err(js_error(format!("\"{other}\" isn't a colour space"))),
    }
}

fn triple(rgb: Rgb) -> Box<[f32]> {
    vec![rgb.r as f32, rgb.g as f32, rgb.b as f32].into_boxed_slice()
}

fn triple_from(values: [f64; 3]) -> Box<[f32]> {
    values.map(|n| n as f32).to_vec().into_boxed_slice()
}

/// Row-major, as `SRGB_TO_DISPLAY_P3` is written.
#[wasm_bindgen(js_name = srgbToDisplayP3Matrix)]
pub fn srgb_to_display_p3_matrix() -> Box<[f32]> {
    color::SRGB_TO_DISPLAY_P3
        .iter()
        .flatten()
        .map(|&n| n as f32)
        .collect::<Vec<_>>()
        .into_boxed_slice()
}

#[wasm_bindgen(js_name = decodeRgb)]
pub fn decode_rgb(r: f64, g: f64, b: f64) -> Box<[f32]> {
    triple(color::decode_rgb(Rgb::new(r, g, b)))
}

#[wasm_bindgen(js_name = encodeIn)]
pub fn encode_in(r: f64, g: f64, b: f64, space: &str) -> Result<Box<[f32]>, JsError> {
    Ok(triple(color::encode_in(
        Rgb::new(r, g, b),
        space_arg(space)?,
    )))
}

#[wasm_bindgen(js_name = inGamut)]
pub fn in_gamut(r: f64, g: f64, b: f64, space: &str) -> Result<bool, JsError> {
    Ok(color::in_gamut(Rgb::new(r, g, b), space_arg(space)?))
}

#[wasm_bindgen(js_name = rgbToHsv)]
pub fn rgb_to_hsv(r: f64, g: f64, b: f64) -> Box<[f32]> {
    let Hsv { h, s, v } = color::rgb_to_hsv(Rgb::new(r, g, b));
    triple_from([h, s, v])
}

#[wasm_bindgen(js_name = hsvToRgb)]
pub fn hsv_to_rgb(h: f64, s: f64, v: f64) -> Box<[f32]> {
    triple(color::hsv_to_rgb(Hsv { h, s, v }))
}

#[wasm_bindgen(js_name = linearToOklch)]
pub fn linear_to_oklch(r: f64, g: f64, b: f64) -> Box<[f32]> {
    let Lch { l, c, h } = color::linear_to_oklch(Rgb::new(r, g, b));
    triple_from([l, c, h])
}

#[wasm_bindgen(js_name = oklchToLinear)]
pub fn oklch_to_linear(l: f64, c: f64, h: f64, space: &str) -> Result<Box<[f32]>, JsError> {
    Ok(triple(color::oklch_to_linear(
        Lch { l, c, h },
        space_arg(space)?,
    )))
}

#[wasm_bindgen(js_name = oklchToLinearUnmapped)]
pub fn oklch_to_linear_unmapped(l: f64, c: f64, h: f64) -> Box<[f32]> {
    triple(color::oklch_to_linear_unmapped(Lch { l, c, h }))
}

#[wasm_bindgen(js_name = linearToHex)]
pub fn linear_to_hex(
    r: f64,
    g: f64,
    b: f64,
    a: f64,
    alpha: bool,
    space: &str,
) -> Result<String, JsError> {
    Ok(color::linear_to_hex(
        Rgba::new(r, g, b, a),
        alpha,
        space_arg(space)?,
    ))
}

/// The linear RGBA of a hex colour, or an empty array if it isn't one.
#[wasm_bindgen(js_name = hexToLinear)]
pub fn hex_to_linear(hex: &str, space: &str) -> Result<Box<[f32]>, JsError> {
    Ok(match color::hex_to_linear(hex, space_arg(space)?) {
        Some(Rgba { r, g, b, a }) => {
            vec![r as f32, g as f32, b as f32, a as f32].into_boxed_slice()
        }
        None => Box::new([]),
    })
}

#[wasm_bindgen(js_name = hsvKeepingHue)]
pub fn hsv_keeping_hue(r: f64, g: f64, b: f64, h: f64, s: f64, v: f64) -> Box<[f32]> {
    let Hsv { h, s, v } = color::hsv_keeping_hue(Rgb::new(r, g, b), Hsv { h, s, v });
    triple_from([h, s, v])
}

/// Only the previous hue matters: a grey's lightness and chroma come from the colour itself.
#[wasm_bindgen(js_name = lchKeepingHue)]
pub fn lch_keeping_hue(r: f64, g: f64, b: f64, h: f64) -> Box<[f32]> {
    let Lch { l, c, h } = color::lch_keeping_hue(Rgb::new(r, g, b), Lch { l: 0.0, c: 0.0, h });
    triple_from([l, c, h])
}
