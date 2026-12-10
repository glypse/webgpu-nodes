// Rust's f64 operations where JavaScript's differ: NaN-ignoring min and max, clamp that keeps
// NaN and -0, and a fused multiply-add. Everything else in graph-math is plain IEEE arithmetic,
// which JavaScript shares.

export function rustMax(a: number, b: number): number {
	if (Number.isNaN(a)) return b;
	if (Number.isNaN(b)) return a;
	if (a === 0 && b === 0) return Object.is(a, -0) && Object.is(b, -0) ? -0 : 0;
	return a >= b ? a : b;
}

export function rustMin(a: number, b: number): number {
	if (Number.isNaN(a)) return b;
	if (Number.isNaN(b)) return a;
	if (a === 0 && b === 0) return Object.is(a, -0) || Object.is(b, -0) ? -0 : 0;
	return a <= b ? a : b;
}

export function rustClamp(x: number, min: number, max: number): number {
	let y = x;
	if (y < min) y = min;
	if (y > max) y = max;
	return y;
}

export function fract(n: number): number {
	return n - Math.floor(n);
}

export const DEGREES_TO_RADIANS = Math.PI / 180;
export const RADIANS_TO_DEGREES = 180 / Math.PI;

/** Degrees in [0, 360), with 0 for a result that would round to 360 or to a subnormal. */
export function normalizeUnsignedDegrees(degrees: number): number {
	const normalized = degrees - Math.floor(degrees / 360) * 360;
	const subnormal = normalized !== 0 && Math.abs(normalized) < 2.2250738585072014e-308;
	return subnormal || normalized >= 360 ? 0 : normalized;
}

const EXPONENT_MASK = 0x7ffn;
const FRACTION_BITS = 52n;
const FRACTION_MASK = (1n << FRACTION_BITS) - 1n;
const view = new DataView(new ArrayBuffer(8));

/** `x` as `mantissa * 2^exponent`, exactly, for a finite `x`. */
function decompose(x: number): { mantissa: bigint; exponent: number } {
	view.setFloat64(0, x);
	const bits = view.getBigUint64(0);
	const biased = (bits >> FRACTION_BITS) & EXPONENT_MASK;
	const fraction = bits & FRACTION_MASK;
	const magnitude = biased === 0n ? fraction : fraction | (1n << FRACTION_BITS);
	const exponent = biased === 0n ? -1074 : Number(biased) - 1075;
	return { mantissa: bits >> 63n ? -magnitude : magnitude, exponent };
}

/** `mantissa * 2^exponent` rounded to the nearest double, ties to even. Normal range only. */
function roundToDouble(mantissa: bigint, exponent: number): number {
	const negative = mantissa < 0n;
	const magnitude = negative ? -mantissa : mantissa;
	const bits = magnitude.toString(2).length;
	let shift = Math.max(bits - 53, 0);
	let significand = magnitude >> BigInt(shift);
	const remainder = magnitude - (significand << BigInt(shift));
	if (shift > 0) {
		const half = 1n << BigInt(shift - 1);
		if (remainder > half || (remainder === half && (significand & 1n) === 1n))
			significand += 1n;
		if (significand === 1n << 53n) {
			significand >>= 1n;
			shift += 1;
		}
	}
	let value = Number(significand);
	let scale = exponent + shift;
	while (scale > 0) {
		const step = Math.min(scale, 1000);
		value *= 2 ** step;
		scale -= step;
	}
	while (scale < 0) {
		const step = Math.max(scale, -1000);
		value *= 2 ** step;
		scale -= step;
	}
	return negative ? -value : value;
}

/** `a * b + c` with one rounding, as Rust's `f64::mul_add`. */
export function fusedMulAdd(a: number, b: number, c: number): number {
	const product = a * b;
	if (!Number.isFinite(a) || !Number.isFinite(b) || !Number.isFinite(c)) return product + c;
	if (product === 0 || c === 0) return product + c;
	const x = decompose(a);
	const y = decompose(b);
	const z = decompose(c);
	const productExponent = x.exponent + y.exponent;
	const exponent = Math.min(productExponent, z.exponent);
	const total =
		((x.mantissa * y.mantissa) << BigInt(productExponent - exponent)) +
		(z.mantissa << BigInt(z.exponent - exponent));
	if (total === 0n) return 0;
	return roundToDouble(total, exponent);
}

/** The Euclidean length of (x, y), as Rust's `f64::hypot`. */
export function hypot(x: number, y: number): number {
	return Math.hypot(x, y);
}
