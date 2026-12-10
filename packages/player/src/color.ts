// Copies the core's `SRGB_TO_DISPLAY_P3`; `$runtime`'s core-parity test keeps them equal.

/** A 3×3 matrix, row by row. */
export type Mat3 = readonly [
	readonly [number, number, number],
	readonly [number, number, number],
	readonly [number, number, number],
];

const f32 = (a: number, b: number, c: number) =>
	[Math.fround(a), Math.fround(b), Math.fround(c)] as const;

/** Between linear sRGB and linear Display P3, both D65, rounded to f32 as the core gives it. */
export const SRGB_TO_DISPLAY_P3: Mat3 = [
	f32(0.822461969, 0.177538031, 0),
	f32(0.033194199, 0.966805801, 0),
	f32(0.017082631, 0.072397441, 0.910519929),
];

/** `m` as a WGSL `mat3x3f`, whose constructor takes columns. */
export function wgslMat3(m: Mat3): string {
	const column = (i: number) => `vec3f(${m.map((row) => row[i]?.toFixed(9)).join(", ")})`;
	return `mat3x3f(${column(0)}, ${column(1)}, ${column(2)})`;
}
