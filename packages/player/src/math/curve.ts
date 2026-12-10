import type { CurvePoint, Vec2 } from "$core";

import { type Cubic, cubicPoint } from "./bezier";
import { rustClamp, rustMax } from "./float";

export type CurveSegment = [Vec2, Vec2, Vec2, Vec2];

export const DEGENERATE_COEFFICIENT = 1e-6;
export const ROOT_TOLERANCE = 1e-6;

function handles(point: CurvePoint): [Vec2, Vec2] {
	if (point.kind === "vector")
		return [
			{ x: 0, y: 0 },
			{ x: 0, y: 0 },
		];
	return [point.left, point.right];
}

export function curveSegments(points: readonly CurvePoint[]): CurveSegment[] {
	const segments: CurveSegment[] = [];
	for (let i = 1; i < points.length; i++) {
		const a = points[i - 1];
		const b = points[i];
		if (!a || !b) continue;
		const out = handles(a)[1];
		const into = handles(b)[0];
		const reachOut = rustMax(out.x, 0);
		const reachIn = rustMax(-into.x, 0);
		const span = rustMax(b.x - a.x, 0);
		const reach = reachOut + reachIn;
		const fac = reach > span ? span / reach : 1;
		segments.push([
			{ x: a.x, y: a.y },
			{ x: a.x + reachOut * fac, y: a.y + out.y * fac },
			{ x: b.x - reachIn * fac, y: b.y + into.y * fac },
			{ x: b.x, y: b.y },
		]);
	}
	return segments;
}

function toCubic([p0, c0, c1, p1]: CurveSegment): Cubic {
	return { p0, p1: c0, p2: c1, p3: p1 };
}

export function segmentPoint(segment: CurveSegment, t: number): Vec2 {
	return cubicPoint(toCubic(segment), t);
}

export function segmentParameter(segment: CurveSegment, x: number): number {
	const [p0, c0, c1, p1] = segment;
	if (p1.x <= p0.x) return 0.5;
	if (p1.x - x < x - p0.x) return 1 - localParameter([p1, c1, c0, p0], x);
	return localParameter(segment, x);
}

function localParameter([p0, c0, c1, p1]: CurveSegment, x: number): number {
	const guess = rustClamp((x - p0.x) / (p1.x - p0.x), 0, 1);
	const e1 = c0.x - p0.x;
	const e2 = c1.x - c0.x;
	const e3 = p1.x - c1.x;
	const k: [number, number, number, number] = [p0.x - x, 3 * e1, 3 * (e2 - e1), e1 - 2 * e2 + e3];
	let best: number | undefined;
	for (const t of polynomialRoots(k)) {
		if (!(t >= -ROOT_TOLERANCE && t <= 1 + ROOT_TOLERANCE)) continue;
		const clamped = rustClamp(t, 0, 1);
		if (best === undefined || Math.abs(clamped - guess) < Math.abs(best - guess)) {
			best = clamped;
		}
	}
	return best ?? guess;
}

function polynomialRoots([k0, k1, k2, k3]: [number, number, number, number]): number[] {
	let scale = 0;
	for (const c of [k0, k1, k2, k3]) scale = rustMax(scale, Math.abs(c));
	const threshold = DEGENERATE_COEFFICIENT * scale;
	if (Math.abs(k3) > threshold) {
		return cubicRoots(k0 / k3, k1 / (3 * k3), k2 / (3 * k3));
	}
	if (Math.abs(k2) > threshold) return quadraticRoots(k0 / k2, k1 / k2);
	if (Math.abs(k1) > threshold) return [-k0 / k1];
	return [];
}

function cubicRoots(c0: number, c1: number, c2: number): number[] {
	const d0 = c1 - c2 * c2;
	const d1 = c0 - c1 * c2;
	const d2 = c2 * c0 - c1 * c1;
	const d = 4 * d0 * d2 - d1 * d1;
	const de = d1 - 2 * c2 * d0;
	const signDe = de < 0 ? -1 : 1;
	const sqrtNegD0 = Math.sqrt(rustMax(-d0, 0));
	if (d < 0) {
		const sq = Math.sqrt(-0.25 * d);
		const r = -0.5 * de;
		const u = Math.cbrt(r + (r < 0 ? -sq : sq));
		return [u - d0 / u - c2];
	}
	if (d === 0) {
		const t1 = sqrtNegD0 * signDe;
		return [t1 - c2, -2 * t1 - c2];
	}
	const th = Math.atan2(Math.sqrt(d), -de) / 3;
	const sn = Math.sin(th);
	const cs = Math.cos(th);
	const ss3 = sn * Math.sqrt(3);
	const t = 2 * sqrtNegD0;
	const roots: [number, number, number] = [
		t * cs - c2,
		t * 0.5 * (-cs + ss3) - c2,
		t * 0.5 * (-cs - ss3) - c2,
	];
	const a = Math.abs(roots[0]);
	const b = Math.abs(roots[1]);
	const c = Math.abs(roots[2]);
	let i: 0 | 1 | 2 = 2;
	let j: 0 | 1 | 2 = 0;
	let k: 0 | 1 | 2 = 1;
	if (a <= b && a <= c) {
		i = 0;
		j = 1;
		k = 2;
	} else if (b <= c) {
		i = 1;
		j = 0;
		k = 2;
	}
	const product = roots[j] * roots[k];
	if (product !== 0) roots[i] = -c0 / product;
	return roots;
}

function quadraticRoots(c0: number, c1: number): number[] {
	const arg = c1 * c1 - 4 * c0;
	if (arg < 0) return [];
	if (arg === 0) return [-0.5 * c1];
	const signC1 = c1 < 0 ? -1 : 1;
	const root1 = -0.5 * (c1 + signC1 * Math.sqrt(arg));
	return [root1, c0 / root1];
}

export function evaluateCurve(points: readonly CurvePoint[], x: number): number {
	const first = points[0];
	const last = points[points.length - 1];
	if (!first || !last) return 0;
	if (x <= first.x) return first.y;
	for (const segment of curveSegments(points)) {
		if (x < segment[3].x) return segmentPoint(segment, segmentParameter(segment, x)).y;
	}
	return last.y;
}
