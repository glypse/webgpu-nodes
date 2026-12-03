// Colour maths: the core converts every colour, the pickers call these per pointer move.
// Colours are linear sRGB (what shaders compute with), components unbounded above for HDR
// and below for colours past sRGB. HSV is of the sRGB-encoded colour, as Blender shows it;
// hex and on-screen swatches are encoded in the colour space shown.

import type { ColorSpace } from "../generated/ColorSpace";
import { core } from "./init";

export type Rgb = { r: number; g: number; b: number };
export type Rgba = Rgb & { a: number };
/** Hue, saturation and value in [0, 1]. */
export type Hsv = { h: number; s: number; v: number };
/** OKLch: lightness in [0, 1], chroma (about [0, 0.37] in sRGB), hue in degrees. */
export type Lch = { l: number; c: number; h: number };

/** A 3×3 matrix, row by row. */
export type Mat3 = readonly [
	readonly [number, number, number],
	readonly [number, number, number],
	readonly [number, number, number],
];

export const COLOR_MODES = ["rgb", "hsv", "oklch"] as const;

/**
 * What three colour components are. RGB is linear (what the shader computes
 * with); HSV is of the sRGB-encoded colour, hue in [0, 1] (as Blender); OKLch
 * has its hue in degrees.
 */
export type ColorMode = (typeof COLOR_MODES)[number];

/** Three components of a colour, in a `ColorMode`. */
export type ColorComponents = readonly [number, number, number];

const rgbOf = (out: Float32Array): Rgb => ({ r: out[0] ?? 0, g: out[1] ?? 0, b: out[2] ?? 0 });
const hsvOf = (out: Float32Array): Hsv => ({ h: out[0] ?? 0, s: out[1] ?? 0, v: out[2] ?? 0 });
const lchOf = (out: Float32Array): Lch => ({ l: out[0] ?? 0, c: out[1] ?? 0, h: out[2] ?? 0 });

/** Between linear sRGB and linear Display P3, both D65. */
export const SRGB_TO_DISPLAY_P3: Mat3 = (() => {
	const m = core().srgbToDisplayP3Matrix();
	const at = (i: number) => m[i] ?? 0;
	return [
		[at(0), at(1), at(2)],
		[at(3), at(4), at(5)],
		[at(6), at(7), at(8)],
	];
})();

/** `m` as a WGSL `mat3x3f`, whose constructor takes columns. */
export function wgslMat3(m: Mat3): string {
	const column = (i: number) => `vec3f(${m.map((row) => row[i]?.toFixed(9)).join(", ")})`;
	return `mat3x3f(${column(0)}, ${column(1)}, ${column(2)})`;
}

/** Linear RGB of gamma-encoded RGB (sRGB's transfer curve). */
export function decodeRgb({ r, g, b }: Rgb): Rgb {
	return rgbOf(core().decodeRgb(r, g, b));
}

/** A linear sRGB colour, gamma-encoded in `space` (whose transfer curve is sRGB's). */
export function encodeIn({ r, g, b }: Rgb, space: ColorSpace): Rgb {
	return rgbOf(core().encodeIn(r, g, b, space));
}

/** Whether a linear sRGB colour is within `space`'s gamut, up to rounding. */
export function inGamut({ r, g, b }: Rgb, space: ColorSpace): boolean {
	return core().inGamut(r, g, b, space);
}

/** HSV of an (encoded) RGB colour, clamped to [0, 1] first. */
export function rgbToHsv({ r, g, b }: Rgb): Hsv {
	return hsvOf(core().rgbToHsv(r, g, b));
}

export function hsvToRgb({ h, s, v }: Hsv): Rgb {
	return rgbOf(core().hsvToRgb(h, s, v));
}

/** OKLch of a linear RGB colour. */
export function linearToOklch({ r, g, b }: Rgb): Lch {
	return lchOf(core().linearToOklch(r, g, b));
}

/** Linear RGB of an OKLch colour as is: outside [0, 1] when out of the sRGB gamut. */
export function oklchToLinearUnmapped({ l, c, h }: Lch): Rgb {
	return rgbOf(core().oklchToLinearUnmapped(l, c, h));
}

/**
 * Linear sRGB of an OKLch colour, mapped into `space`'s gamut: lightness and hue
 * kept, chroma lowered until the colour fits or its clip is less than a just
 * noticeable difference away. Clipping each channel instead shifts hue and
 * lightness.
 */
export function oklchToLinear({ l, c, h }: Lch, space: ColorSpace = "srgb"): Rgb {
	return rgbOf(core().oklchToLinear(l, c, h, space));
}

/** `#RRGGBB` (or `#RRGGBBAA` with `alpha`) of a linear colour, encoded in `space`. */
export function linearToHex(color: Rgba, alpha: boolean, space: ColorSpace = "srgb"): string {
	return core().linearToHex(color.r, color.g, color.b, color.a, alpha, space);
}

/**
 * The linear colour of a hex string (`#RGB`, `#RGBA`, `#RRGGBB` or
 * `#RRGGBBAA`, `#` optional) encoded in `space`, or undefined if it isn't one.
 */
export function hexToLinear(hex: string, space: ColorSpace = "srgb"): Rgba | undefined {
	const out = core().hexToLinear(hex, space);
	if (out.length !== 4) return undefined;
	return { r: out[0] ?? 0, g: out[1] ?? 0, b: out[2] ?? 0, a: out[3] ?? 1 };
}

/**
 * HSV (of the sRGB-encoded colour) of a linear one, keeping `previous`'s
 * hue for a grey and its hue and saturation for black, which have none: so
 * a hue survives going through them, as in Blender.
 */
export function hsvKeepingHue(color: Rgb, previous: Hsv): Hsv {
	return hsvOf(
		core().hsvKeepingHue(color.r, color.g, color.b, previous.h, previous.s, previous.v),
	);
}

/** OKLch of a linear colour, keeping `previous`'s hue for a grey, which has none. */
export function lchKeepingHue(color: Rgb, previous: Lch): Lch {
	return lchOf(core().lchKeepingHue(color.r, color.g, color.b, previous.h));
}
