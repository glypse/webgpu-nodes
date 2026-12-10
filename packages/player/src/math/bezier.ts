import type { Vec2 } from "$core";

/** A cubic Bezier segment: start, two control points, end. */
export type Cubic = { p0: Vec2; p1: Vec2; p2: Vec2; p3: Vec2 };

/** The point at `t`, in the order graph-math evaluates it, so the bits agree. */
export function cubicPoint({ p0, p1, p2, p3 }: Cubic, t: number): Vec2 {
	const mt = 1 - t;
	const w0 = mt * mt * mt;
	const w1 = mt * mt * 3;
	const w2 = mt * 3;
	const at = (a: number, b: number, c: number, d: number) =>
		a * w0 + (b * w1 + (c * w2 + d * t) * t) * t;
	return { x: at(p0.x, p1.x, p2.x, p3.x), y: at(p0.y, p1.y, p2.y, p3.y) };
}
