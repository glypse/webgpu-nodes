import type { ColorSpace } from "$core";

import {
	DEGREES_TO_RADIANS,
	fract,
	fusedMulAdd,
	hypot,
	normalizeUnsignedDegrees,
	RADIANS_TO_DEGREES,
	rustClamp,
	rustMax,
} from "./float";

export type Rgb = { r: number; g: number; b: number };
export type Hsv = { h: number; s: number; v: number };
export type Lch = { l: number; c: number; h: number };
export type ColorMode = "rgb" | "hsv" | "oklch";
export type ColorComponents = [number, number, number];

type Lab = { l: number; a: number; b: number };
type Mat3 = readonly [
	readonly [number, number, number],
	readonly [number, number, number],
	readonly [number, number, number],
];

export const ACHROMATIC = 1e-4;

// graph-math's f64 matrices; the shader's copy in `../color` is rounded to f32.
const SRGB_TO_DISPLAY_P3: Mat3 = [
	[0.822461969, 0.177538031, 0],
	[0.033194199, 0.966805801, 0],
	[0.017082631, 0.072397441, 0.910519929],
];

const DISPLAY_P3_TO_SRGB: Mat3 = [
	[1.224940176, -0.224940176, 0],
	[-0.042056955, 1.042056955, 0],
	[-0.019637555, -0.078636046, 1.0982736],
];

export function srgbEncode(linear: number): number {
	const x = rustMax(linear, 0);
	return x <= 0.0031308 ? 12.92 * x : Math.pow(x, 1 / 2.4) * 1.055 - 0.055;
}

export function srgbDecode(encoded: number): number {
	const x = rustMax(encoded, 0);
	return x <= 0.04045 ? (1 / 12.92) * x : Math.pow(fusedMulAdd(x, 1 / 1.055, 0.055 / 1.055), 2.4);
}

export function encodeRgb({ r, g, b }: Rgb): Rgb {
	return { r: srgbEncode(r), g: srgbEncode(g), b: srgbEncode(b) };
}

export function decodeRgb({ r, g, b }: Rgb): Rgb {
	return { r: srgbDecode(r), g: srgbDecode(g), b: srgbDecode(b) };
}

function applyMat3(m: Mat3, { r, g, b }: Rgb): Rgb {
	const row = ([m0, m1, m2]: readonly [number, number, number]) => m0 * r + m1 * g + m2 * b;
	return { r: row(m[0]), g: row(m[1]), b: row(m[2]) };
}

export function toGamut(rgb: Rgb, space: ColorSpace): Rgb {
	return space === "srgb" ? rgb : applyMat3(SRGB_TO_DISPLAY_P3, rgb);
}

export function fromGamut(rgb: Rgb, space: ColorSpace): Rgb {
	return space === "srgb" ? rgb : applyMat3(DISPLAY_P3_TO_SRGB, rgb);
}

export function encodeIn(color: Rgb, space: ColorSpace): Rgb {
	return encodeRgb(toGamut(color, space));
}

export function decodeFrom(color: Rgb, space: ColorSpace): Rgb {
	return fromGamut(decodeRgb(color), space);
}

function clip({ r, g, b }: Rgb): Rgb {
	return {
		r: rustClamp(r, 0, 1),
		g: rustClamp(g, 0, 1),
		b: rustClamp(b, 0, 1),
	};
}

export function clipToGamut(rgb: Rgb, space: ColorSpace): Rgb {
	return fromGamut(clip(toGamut(rgb, space)), space);
}

export function inGamut(rgb: Rgb, space: ColorSpace): boolean {
	const EPSILON = 1e-5;
	const { r, g, b } = toGamut(rgb, space);
	return [r, g, b].every((n) => n >= -EPSILON && n <= 1 + EPSILON);
}

/** HSV of an RGB colour, clamped to [0, 1] first; hue in turns. */
export function rgbToHsv(rgb: Rgb): Hsv {
	const red = rustMax(rustClamp(rgb.r, 0, 1), 0);
	const green = rustMax(rustClamp(rgb.g, 0, 1), 0);
	const blue = rustMax(rustClamp(rgb.b, 0, 1), 0);
	let max: number;
	let min: number;
	let sep: number;
	let coeff: number;
	if (red > green) {
		max = red;
		min = green;
		sep = green - blue;
		coeff = 0;
	} else {
		max = green;
		min = red;
		sep = blue - red;
		coeff = 2;
	}
	if (blue > max) {
		max = blue;
		sep = red - green;
		coeff = 4;
	} else {
		min = blue < min ? blue : min;
	}
	let h = 0;
	let s = 0;
	if (max !== min) {
		const d = max - min;
		h = (sep / d + coeff) * 60;
		s = d / max;
	}
	return { h: normalizeUnsignedDegrees(h) / 360, s, v: max };
}

/** RGB of an HSV colour (hue in turns, wrapped), as an sRGB-encoded colour. */
export function hsvToRgb({ h, s, v }: Hsv): Rgb {
	const hue = ((h % 1) + 1) % 1;
	const c = v * s;
	const sector = normalizeUnsignedDegrees(hue * 360) / 60;
	const modTwo = sector - Math.floor(sector * 0.5) * 2;
	const x = c * (1 - Math.abs(modTwo - 1));
	const m = v - c;
	const zone = (lo: number) => sector >= lo && sector < lo + 1;
	const z0 = zone(0);
	const z1 = zone(1);
	const z2 = zone(2);
	const z3 = zone(3);
	const z4 = zone(4);
	const red = z1 || z4 ? x : z2 || z3 ? 0 : c;
	const green = z0 || z3 ? x : z1 || z2 ? c : 0;
	const blue = z0 || z1 ? 0 : z3 || z4 ? c : x;
	return { r: red + m, g: green + m, b: blue + m };
}

/** Lab from linear sRGB, as palette computes it. */
function linearToOklab({ r, g, b }: Rgb): Lab {
	const l = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b;
	const m = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b;
	const s = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b;
	const lc = Math.cbrt(l);
	const mc = Math.cbrt(m);
	const sc = Math.cbrt(s);
	return {
		l: 0.2104542553 * lc + 0.793617785 * mc - 0.0040720468 * sc,
		a: 1.9779984951 * lc - 2.428592205 * mc + 0.4505937099 * sc,
		b: 0.0259040371 * lc + 0.7827717662 * mc - 0.808675766 * sc,
	};
}

function oklabToLinear({ l, a, b }: Lab): Rgb {
	const lp = l + 0.3963377774 * a + 0.2158037573 * b;
	const mp = l - 0.1055613458 * a - 0.0638541728 * b;
	const sp = l - 0.0894841775 * a - 1.291485548 * b;
	const cl = lp * lp * lp;
	const cm = mp * mp * mp;
	const cs = sp * sp * sp;
	return {
		r: 4.0767416621 * cl - 3.3077115913 * cm + 0.2309699292 * cs,
		g: -1.2684380046 * cl + 2.6097574011 * cm - 0.3413193965 * cs,
		b: -0.0041960863 * cl - 0.7034186147 * cm + 1.707614701 * cs,
	};
}

/** Lab of an OKLch colour; palette takes the hue's cosine and sine from its radians. */
function oklchToOklab(l: number, c: number, h: number): Lab {
	const radians = h * DEGREES_TO_RADIANS;
	const chroma = rustMax(c, 0);
	return {
		l,
		a: Math.cos(radians) * chroma,
		b: Math.sin(radians) * chroma,
	};
}

export function linearToOklch(rgb: Rgb): Lch {
	const lab = linearToOklab(rgb);
	const chroma = hypot(lab.a, lab.b);
	const hueDegrees = (Math.PI + Math.atan2(-lab.b, -lab.a)) * RADIANS_TO_DEGREES;
	return { l: lab.l, c: chroma, h: normalizeUnsignedDegrees(hueDegrees) };
}

export function oklchToLinearUnmapped({ l, c, h }: Lch): Rgb {
	return oklabToLinear(oklchToOklab(l, c, h));
}

export function oklchToLinear({ l, c, h }: Lch, space: ColorSpace): Rgb {
	const JND = 0.02;
	if (l >= 1) return { r: 1, g: 1, b: 1 };
	if (l <= 0) return { r: 0, g: 0, b: 0 };
	const clip2 = (rgb: Rgb) => clipToGamut(rgb, space);
	const offBy = (lab: Lab, clipped: Rgb) => {
		const mapped = linearToOklab(clipped);
		return hypot(hypot(mapped.l - lab.l, mapped.a - lab.a), mapped.b - lab.b);
	};
	const fits = (rgb: Rgb) => {
		const clipped = clip2(rgb);
		return hypot(hypot(rgb.r - clipped.r, rgb.g - clipped.g), rgb.b - clipped.b) <= 1e-5;
	};
	const origin = oklchToOklab(l, c, h);
	const originClip = clip2(oklabToLinear(origin));
	if (offBy(origin, originClip) < JND) return originClip;
	let low = 0;
	let high = c;
	let lowInGamut = true;
	for (let i = 0; i < 16; i++) {
		const mid = (low + high) / 2;
		const lab = oklchToOklab(l, mid, h);
		const rgb = oklabToLinear(lab);
		const inside = fits(rgb);
		const near = offBy(lab, clip2(rgb)) < JND;
		if ((lowInGamut && inside) || near) {
			lowInGamut = lowInGamut && (inside || !near);
			low = mid;
		} else {
			high = mid;
		}
	}
	return clip2(oklabToLinear(oklchToOklab(l, low, h)));
}

export function colorToLinear(mode: ColorMode, [x, y, z]: ColorComponents): Rgb {
	switch (mode) {
		case "rgb":
			return { r: x, g: y, b: z };
		case "hsv":
			return decodeRgb(hsvToRgb({ h: fract(x), s: y, v: z }));
		case "oklch":
			return oklchToLinear({ l: x, c: y, h: z }, "srgb");
	}
}

/** `turns` stands in for a hue that doesn't show (grey, black), so it survives the trip. */
export function linearToColor(mode: ColorMode, rgb: Rgb, turns: number): ColorComponents {
	switch (mode) {
		case "rgb":
			return [rgb.r, rgb.g, rgb.b];
		case "hsv": {
			const { h, s, v } = rgbToHsv(encodeRgb(rgb));
			return [s > 0 && v > 0 ? h : turns, s, v];
		}
		case "oklch": {
			const { l, c, h } = linearToOklch(rgb);
			return c < ACHROMATIC ? [l, 0, turns * 360] : [l, c, h];
		}
	}
}

export function convertColorMode(
	from: ColorMode,
	to: ColorMode,
	components: ColorComponents,
): ColorComponents {
	const [x, , z] = components;
	const turns = from === "hsv" ? x : from === "oklch" ? z / 360 : 0;
	return linearToColor(to, colorToLinear(from, components), turns);
}
