//! WGSL reading a texture as its format allows.

use crate::passes::TextureFormat;
use crate::types::{SamplerAddress, SamplerFilter, ScalarKind, WgslCtx};

/// The texel index of `i` on an axis of `n` texels, for an extension code
/// (1 repeat, 2 mirror, anything else clamps), as a filterable sampler addresses it.
pub const TEXEL_INDEX_FN: &str = "texture_texel_index";

pub const TEXEL_INDEX_SOURCE: &str =
    "fn texture_texel_index(i: i32, n: i32, extension: u32) -> i32 {
	if (extension == 1u) {
		return ((i % n) + n) % n;
	}
	if (extension == 2u) {
		let period = ((i % (2 * n)) + 2 * n) % (2 * n);
		return select(period, 2 * n - 1 - period, period >= n);
	}
	return clamp(i, 0, n - 1);
}";

/// The texel containing `p`, each axis addressed on its own.
pub const TEXEL_FN: &str = "texture_texel";

pub const TEXEL_SOURCE: &str = "fn texture_texel(p: vec2f, size: vec2i, extension: u32) -> vec2i {
	let c = vec2i(floor(p));
	return vec2i(texture_texel_index(c.x, size.x, extension), texture_texel_index(c.y, size.y, extension));
}";

pub const BILINEAR_FN: &str = "texture_bilinear";

/// Linear filtering by hand, for 32-bit floats, which hardware filtering can't read.
/// Each of the four texels wraps or mirrors on its own, as a filterable sampler's addressing does.
/// A weight within a 256th of 0 or 1 snaps to it, as hardware's 8-bit fractional weights do:
/// float error at a texel's centre must not blend in the neighbour.
pub const BILINEAR_SOURCE: &str =
    "fn texture_bilinear(t: texture_2d<f32>, coords: vec2f, level: i32, extension: u32) -> vec4f {
	let size = vec2i(textureDimensions(t, level));
	let p = coords * vec2f(size) - 0.5;
	let base = vec2i(floor(p));
	let f0 = p - floor(p);
	let f = select(f0, round(f0), abs(f0 - round(f0)) <= vec2f(1.0 / 256.0));
	let x0 = texture_texel_index(base.x, size.x, extension);
	let x1 = texture_texel_index(base.x + 1, size.x, extension);
	let y0 = texture_texel_index(base.y, size.y, extension);
	let y1 = texture_texel_index(base.y + 1, size.y, extension);
	let a = textureLoad(t, vec2i(x0, y0), level);
	let b = textureLoad(t, vec2i(x1, y0), level);
	let c = textureLoad(t, vec2i(x0, y1), level);
	let d = textureLoad(t, vec2i(x1, y1), level);
	return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}";

/// Blends the two levels around a fractional one, as a filterable texture's sampler does.
pub const TRILINEAR_FN: &str = "texture_trilinear";

/// `levels` is the texture's mip level count, which GLSL ES 3.00 can't query.
pub const TRILINEAR_SOURCE: &str =
    "fn texture_trilinear(t: texture_2d<f32>, levels: u32, coords: vec2f, level: f32, extension: u32) -> vec4f {
	let clamped = clamp(level, 0.0, f32(levels - 1u));
	let lower = floor(clamped);
	let f = clamped - lower;
	let a = texture_bilinear(t, coords, i32(lower), extension);
	if (f == 0.0) {
		return a;
	}
	return mix(a, texture_bilinear(t, coords, i32(lower) + 1, extension), f);
}";

/// The level literal of the base level, which needs no second read.
fn is_base_level(level: &str) -> bool {
    level == "0.0" || level == "f32(0)" || level == "f32(0.0)"
}

/// What reading a texture asks of the shader around it.
pub trait ReadEnv {
    /// The module-scope sampler filtering and addressing as asked.
    fn sampler(&mut self, filter: SamplerFilter, address: SamplerAddress) -> String;
    /// Declares a function once however many ask for it by `name`; returns `name`.
    fn define(&mut self, name: &str, source: &str) -> String;
    /// The u32 expression of a texture's mip level count.
    fn levels(&mut self, texture: &str) -> String;
    /// The texture variable to sample `texture` with a sampler of this filter and address.
    fn sampled(&mut self, texture: &str, filter: SamplerFilter, address: SamplerAddress) -> String;
}

impl ReadEnv for WgslCtx<'_> {
    fn sampler(&mut self, filter: SamplerFilter, address: SamplerAddress) -> String {
        WgslCtx::sampler(self, filter, address)
    }

    fn define(&mut self, name: &str, source: &str) -> String {
        self.define_fn(name, source)
    }

    fn levels(&mut self, texture: &str) -> String {
        self.texture_levels(texture)
    }

    fn sampled(&mut self, texture: &str, filter: SamplerFilter, address: SamplerAddress) -> String {
        self.sampled_texture(texture, filter, address)
    }
}

/// A `textureLoad` of a texture of `format` as a `vec4f`.
pub fn texel_as_color(load: &str, format: TextureFormat) -> String {
    if format.scalar() == ScalarKind::F32 {
        load.to_owned()
    } else {
        format!("vec4f({load})")
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ReadOptions<'a> {
    pub filter: SamplerFilter,
    pub address: SamplerAddress,
    /// The mip level, an f32 expression: the base level without.
    pub level: Option<&'a str>,
    /// The extension code, a u32 expression (1 repeat, 2 mirror, else clamp),
    /// applied to each texel a read takes when the format is read by hand.
    pub extension: &'a str,
}

impl Default for ReadOptions<'_> {
    fn default() -> Self {
        Self {
            filter: SamplerFilter::Linear,
            address: SamplerAddress::Clamp,
            level: None,
            extension: "0u",
        }
    }
}

/// A texture's value at `coords` (origin top-left, 0 to 1): sampled where
/// the format filters, else by hand: 32-bit floats bilinearly, integers
/// (which can't be interpolated) at the nearest texel. Where read by hand,
/// the extension addresses each texel index, never the coordinates, so the
/// texels either side of an edge blend as a sampler's would.
pub fn read_texture(
    env: &mut dyn ReadEnv,
    texture: &str,
    format: TextureFormat,
    coords: &str,
    options: ReadOptions<'_>,
) -> String {
    if format.is_filterable() {
        let sampler = env.sampler(options.filter, options.address);
        let view = env.sampled(texture, options.filter, options.address);
        return format!(
            "textureSampleLevel({view}, {sampler}, {coords}, {})",
            options.level.unwrap_or("0.0")
        );
    }
    let extension = options.extension;
    // A fractional level of a 32-bit float blends its two levels, as a filterable texture would.
    if format.scalar() == ScalarKind::F32
        && options.filter == SamplerFilter::Linear
        && let Some(level) = options.level.filter(|l| !is_base_level(l))
    {
        env.define(TEXEL_INDEX_FN, TEXEL_INDEX_SOURCE);
        env.define(BILINEAR_FN, BILINEAR_SOURCE);
        let trilinear = env.define(TRILINEAR_FN, TRILINEAR_SOURCE);
        let levels = env.levels(texture);
        return format!("{trilinear}({texture}, {levels}, {coords}, {level}, {extension})");
    }
    // Texel reads take whole levels, which have to exist.
    let whole = match options.level {
        None => "0".to_owned(),
        Some(level) => {
            let levels = env.levels(texture);
            format!("clamp(i32(round({level})), 0, i32({levels}) - 1)")
        }
    };
    if format.scalar() == ScalarKind::F32 && options.filter == SamplerFilter::Linear {
        env.define(TEXEL_INDEX_FN, TEXEL_INDEX_SOURCE);
        let bilinear = env.define(BILINEAR_FN, BILINEAR_SOURCE);
        return format!("{bilinear}({texture}, {coords}, {whole}, {extension})");
    }
    let texel = env.define(TEXEL_FN, TEXEL_SOURCE);
    env.define(TEXEL_INDEX_FN, TEXEL_INDEX_SOURCE);
    let size = format!("vec2i(textureDimensions({texture}, {whole}))");
    let load = format!(
        "textureLoad({texture}, {texel}(({coords}) * vec2f({size}), {size}, {extension}), {whole})"
    );
    texel_as_color(&load, format)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Defs(Vec<String>);

    impl ReadEnv for Defs {
        fn sampler(&mut self, _: SamplerFilter, _: SamplerAddress) -> String {
            "sampler".to_owned()
        }

        fn define(&mut self, name: &str, _: &str) -> String {
            self.0.push(name.to_owned());
            name.to_owned()
        }

        fn levels(&mut self, _: &str) -> String {
            "levels".to_owned()
        }

        fn sampled(&mut self, texture: &str, _: SamplerFilter, _: SamplerAddress) -> String {
            texture.to_owned()
        }
    }

    fn read(format: TextureFormat, level: Option<&str>) -> String {
        read_texture(
            &mut Defs(Vec::new()),
            "t",
            format,
            "uv",
            ReadOptions {
                level,
                ..ReadOptions::default()
            },
        )
    }

    #[test]
    fn a_fractional_level_of_a_float_blends_its_two_levels() {
        let code = read(TextureFormat::R32Float, Some("level"));
        assert_eq!(code, "texture_trilinear(t, levels, uv, level, 0u)");
    }

    #[test]
    fn the_base_level_is_read_once() {
        assert_eq!(
            read(TextureFormat::R32Float, Some("0.0")),
            "texture_bilinear(t, uv, clamp(i32(round(0.0)), 0, i32(levels) - 1), 0u)"
        );
    }

    #[test]
    fn a_filterable_format_samples_at_the_level() {
        assert_eq!(
            read(TextureFormat::Rgba16Float, Some("level")),
            "textureSampleLevel(t, sampler, uv, level)"
        );
    }
}
