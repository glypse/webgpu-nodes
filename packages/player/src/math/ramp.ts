import {
	ACHROMATIC,
	decodeRgb,
	encodeRgb,
	linearToOklch,
	oklchToLinearUnmapped,
	type Rgb,
} from "./color";
import { fract, rustClamp, rustMax, rustMin } from "./float";

export type Vec4 = [number, number, number, number];

export type RampColorStop = { position: number; color: Vec4 };

export type RampModes = { interpolation: number; space: number; hue: number };

export const RAMP_LINEAR = 0;
export const RAMP_EASE = 1;
export const RAMP_SMOOTH = 2;
export const RAMP_CARDINAL = 3;
export const RAMP_B_SPLINE = 4;
export const RAMP_CONSTANT = 5;

export const RAMP_RGB = 0;
export const RAMP_HSV = 1;
export const RAMP_OKLCH = 2;

export const HUE_SHORTER = 0;
export const HUE_LONGER = 1;
export const HUE_INCREASING = 2;
export const HUE_DECREASING = 3;

export const RAMP_ACHROMATIC = ACHROMATIC;
export const RAMP_CARDINAL_TENSION = 0.71;

function clamp01(n: number): number {
	return Number.isNaN(n) ? 0 : rustClamp(n, 0, 1);
}

function add(a: Vec4, b: Vec4): Vec4 {
	return [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]];
}

function sub(a: Vec4, b: Vec4): Vec4 {
	return [a[0] - b[0], a[1] - b[1], a[2] - b[2], a[3] - b[3]];
}

function scale(a: Vec4, k: number): Vec4 {
	return [a[0] * k, a[1] * k, a[2] * k, a[3] * k];
}

function mix(a: Vec4, b: Vec4, t: number): Vec4 {
	return add(a, scale(sub(b, a), t));
}

function weighted(points: Vec4[], weights: number[]): Vec4 {
	let sum: Vec4 = [0, 0, 0, 0];
	points.forEach((p, i) => {
		sum = add(sum, scale(p, weights[i] ?? 0));
	});
	return sum;
}

const ZERO4: Vec4 = [0, 0, 0, 0];

/** HSV of an sRGB-encoded colour, unclamped above; hue in turns. */
function encodedToHsv({ r, g, b }: Rgb): [number, number, number] {
	const max = rustMax(rustMax(r, g), b);
	const delta = max - rustMin(rustMin(r, g), b);
	let h = 0;
	if (delta > 0) {
		if (max === r) h = (g - b) / delta + (g < b ? 6 : 0);
		else if (max === g) h = (b - r) / delta + 2;
		else h = (r - g) / delta + 4;
	}
	return [h / 6, max > 0 ? delta / max : 0, max];
}

function hsvToEncoded(h: number, s: number, v: number): Rgb {
	const sector = fract(h) * 6;
	const channel = (n: number) => {
		const k = (n + sector) % 6;
		return v - v * s * rustClamp(rustMin(k, 4 - k), 0, 1);
	};
	return { r: channel(5), g: channel(3), b: channel(1) };
}

/** A colour (linear RGB and alpha) in `space`, polar ones hue first in turns. */
export function rampToSpace(color: Vec4, space: number): Vec4 {
	const [r, g, b, a] = color;
	switch (space) {
		case RAMP_HSV: {
			const [h, s, v] = encodedToHsv(encodeRgb({ r, g, b }));
			return [h, s, v, a];
		}
		case RAMP_OKLCH: {
			const { l, c, h } = linearToOklch({ r, g, b });
			return [fract(h / 360), c, l, a];
		}
		default:
			return color;
	}
}

/** The linear RGB (and alpha) of a colour in `space`. */
export function rampFromSpace(color: Vec4, space: number): Vec4 {
	const [x, y, z, a] = color;
	switch (space) {
		case RAMP_HSV: {
			const { r, g, b } = decodeRgb(hsvToEncoded(x, clamp01(y), rustMax(z, 0)));
			return [r, g, b, a];
		}
		case RAMP_OKLCH: {
			const { r, g, b } = oklchToLinearUnmapped({
				l: rustMax(z, 0),
				c: rustMax(y, 0),
				h: fract(x) * 360,
			});
			return [r, g, b, a];
		}
		default:
			return color;
	}
}

/** How far a hue goes, in turns, from `from` to `to` the way `mode` picks. */
export function hueDelta(from: number, to: number, mode: number): number {
	const d = fract(to - from);
	switch (mode) {
		case HUE_LONGER:
			return d < 0.5 ? d - 1 : d;
		case HUE_INCREASING:
			return d;
		case HUE_DECREASING:
			return d === 0 ? 0 : d - 1;
		default:
			return d > 0.5 ? d - 1 : d;
	}
}

/**
 * Four neighbouring colours' hues unwrapped along the ramp. An achromatic colour takes the hue
 * of its nearest colourful neighbour.
 */
function unwrapHues(q: [Vec4, Vec4, Vec4, Vec4], mode: number): [Vec4, Vec4, Vec4, Vec4] {
	const [c0, c1, c2, c3] = q;
	const [g0, g1, g2, g3] = [c0, c1, c2, c3].map((c) => c[1] < RAMP_ACHROMATIC) as [
		boolean,
		boolean,
		boolean,
		boolean,
	];
	const hue = (c: Vec4) => c[0];
	const h1 = !g1 ? hue(c1) : !g2 ? hue(c2) : !g0 ? hue(c0) : hue(c3);
	const h2 = h1 + (g1 || g2 ? 0 : hueDelta(hue(c1), hue(c2), mode));
	const h0 = g0 ? h1 : h1 - hueDelta(hue(c0), h1, g1 ? HUE_SHORTER : mode);
	const h3 = g3 ? h2 : h2 + hueDelta(h2, hue(c3), g2 ? HUE_SHORTER : mode);
	const withHue = (c: Vec4, h: number): Vec4 => [h, c[1], c[2], c[3]];
	return [withHue(c0, h0), withHue(c1, h1), withHue(c2, h2), withHue(c3, h3)];
}

function sign(n: number): number {
	if (n > 0) return 1;
	if (n < 0) return -1;
	return 0;
}

/** Steffen's slope at `q1`: between its two sides, flat at a peak, so the curve never overshoots. */
function steffenSlope(q0: Vec4, q1: Vec4, q2: Vec4, h0: number, h1: number): Vec4 {
	const left = h0 > 0 ? scale(sub(q1, q0), 1 / h0) : ZERO4;
	const right = h1 > 0 ? scale(sub(q2, q1), 1 / h1) : ZERO4;
	const span = h0 + h1;
	const middle = span > 0 ? scale(add(scale(left, h1), scale(right, h0)), 1 / span) : left;
	const component = (l: number, r: number, m: number) =>
		(sign(l) + sign(r)) * rustMin(rustMin(Math.abs(l), Math.abs(r)), 0.5 * Math.abs(m));
	return [
		component(left[0], right[0], middle[0]),
		component(left[1], right[1], middle[1]),
		component(left[2], right[2], middle[2]),
		component(left[3], right[3], middle[3]),
	];
}

function interpolate(
	interpolation: number,
	x: number,
	[x0, x1, x2, x3]: [number, number, number, number],
	[q0, q1, q2, q3]: [Vec4, Vec4, Vec4, Vec4],
	first: boolean,
	last: boolean,
): Vec4 {
	const t = x2 > x1 ? clamp01((x - x1) / (x2 - x1)) : x >= x2 ? 1 : 0;
	switch (interpolation) {
		case RAMP_CONSTANT:
			return t >= 1 ? q2 : q1;
		case RAMP_EASE:
			return mix(q1, q2, t * t * (3 - 2 * t));
		case RAMP_CARDINAL: {
			const fc = RAMP_CARDINAL_TENSION;
			const t2 = t * t;
			const t3 = t * t * t;
			return weighted(
				[q0, q1, q2, q3],
				[
					-fc * t3 + 2 * fc * t2 - fc * t,
					(2 - fc) * t3 + (fc - 3) * t2 + 1,
					(fc - 2) * t3 + (3 - 2 * fc) * t2 + fc * t,
					fc * t3 - fc * t2,
				],
			);
		}
		case RAMP_B_SPLINE: {
			// End stops are mirrored past the ends, so the curve reaches them.
			const b0 = first ? sub(scale(q1, 2), q2) : q0;
			const b3 = last ? sub(scale(q2, 2), q1) : q3;
			const t2 = t * t;
			const t3 = t * t * t;
			return weighted(
				[b0, q1, q2, b3],
				[
					(-t3 + 3 * t2 - 3 * t + 1) / 6,
					(3 * t3 - 6 * t2 + 4) / 6,
					(-3 * t3 + 3 * t2 + 3 * t + 1) / 6,
					t3 / 6,
				],
			);
		}
		case RAMP_SMOOTH: {
			// Flat at the end stops, as the ramp is past them.
			const h = x2 - x1;
			const m1 = first ? ZERO4 : steffenSlope(q0, q1, q2, x1 - x0, h);
			const m2 = last ? ZERO4 : steffenSlope(q1, q2, q3, h, x3 - x2);
			const t2 = t * t;
			const t3 = t * t * t;
			return add(
				weighted([q1, q2, ZERO4, ZERO4], [2 * t3 - 3 * t2 + 1, -2 * t3 + 3 * t2, 0, 0]),
				weighted([m1, m2, ZERO4, ZERO4], [(t3 - 2 * t2 + t) * h, (t3 - t2) * h, 0, 0]),
			);
		}
		default:
			return mix(q1, q2, t);
	}
}

export function convertStops(stops: readonly RampColorStop[], modes: RampModes): RampColorStop[] {
	return stops.map((s) => ({
		position: s.position,
		color: rampToSpace(s.color, modes.space),
	}));
}

function unwrapAround(
	around: [RampColorStop, RampColorStop, RampColorStop, RampColorStop],
	hue: number,
	space: number,
): [Vec4, Vec4, Vec4, Vec4] {
	const colors = around.map((s) => s.color) as [Vec4, Vec4, Vec4, Vec4];
	return space === RAMP_HSV || space === RAMP_OKLCH ? unwrapHues(colors, hue) : colors;
}

/** `evaluateRamp` for stops already converted by `convertStops`. */
export function evaluateConverted(
	stops: readonly RampColorStop[],
	x: number,
	modes: RampModes,
): Vec4 {
	const count = stops.length;
	const only = stops[0];
	if (!only) return [0, 0, 0, 1];
	if (count < 2) return rampFromSpace(only.color, modes.space);
	let i = 0;
	for (let k = count - 2; k >= 1; k--) {
		if ((stops[k] ?? only).position <= x) {
			i = k;
			break;
		}
	}
	const at = (k: number) => stops[rustClamp(k, 0, count - 1)] ?? only;
	const around = [at(i - 1), at(i), at(i + 1), at(i + 2)] as [
		RampColorStop,
		RampColorStop,
		RampColorStop,
		RampColorStop,
	];
	const first = i === 0;
	const last = i + 2 >= count;
	const q = unwrapAround(around, modes.hue, modes.space);
	if (first) q[0] = q[1];
	if (last) q[3] = q[2];
	const positions = around.map((s) => s.position) as [number, number, number, number];
	return rampFromSpace(
		interpolate(modes.interpolation, x, positions, q, first, last),
		modes.space,
	);
}

/** The colour (linear RGB and alpha) of a ramp at `x`. */
export function evaluateRamp(stops: readonly RampColorStop[], x: number, modes: RampModes): Vec4 {
	const only = stops[0];
	if (!only) return [0, 0, 0, 1];
	if (stops.length === 1) return only.color;
	return evaluateConverted(convertStops(stops, modes), x, modes);
}
