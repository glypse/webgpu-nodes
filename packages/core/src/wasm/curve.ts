// Curve maths: the core computes every edit, the editors call them per pointer move.

import type { CurvePoint } from "../generated/CurvePoint";
import type { CurvePointKind } from "../generated/CurvePointKind";
import type { Vec2 } from "../generated/Vec2";
import { core } from "./init";

export type { CurvePoint, CurvePointKind, Vec2 };

export type CurveSegment = readonly [Vec2, Vec2, Vec2, Vec2];

export type CurvePreset = { id: string; label: string; points: CurvePoint[] };

export type HandleSide = "left" | "right";

type Indexed = { points: CurvePoint[]; index: number };

// eslint-disable-next-line @typescript-eslint/no-unnecessary-type-parameters -- the caller names the type the core writes
const parse = <T>(text: string): T => JSON.parse(text) as T;

export const LINEAR_CURVE: readonly CurvePoint[] = parse(core().linearCurve());

export const CURVE_PRESETS: readonly CurvePreset[] = parse(core().curvePresets());

export function curveSegments(points: readonly CurvePoint[]): CurveSegment[] {
	return parse(core().curveSegments(JSON.stringify(points)));
}

export function segmentPoint(segment: CurveSegment, t: number): Vec2 {
	return parse(core().segmentPoint(JSON.stringify(segment), t));
}

export function evaluateCurve(points: readonly CurvePoint[], x: number): number {
	return core().evaluateCurve(JSON.stringify(points), x);
}

export function pointHandles(point: CurvePoint): { left: Vec2; right: Vec2 } {
	return parse(core().pointHandles(JSON.stringify(point)));
}

export function addCurvePoint(points: readonly CurvePoint[], x: number, y: number): Indexed {
	return parse(core().addCurvePoint(JSON.stringify(points), x, y));
}

export function insertCurvePoint(points: readonly CurvePoint[], x: number): Indexed {
	return parse(core().insertCurvePoint(JSON.stringify(points), x));
}

export function removeCurvePoint(points: readonly CurvePoint[], index: number): CurvePoint[] {
	return parse(core().removeCurvePoint(JSON.stringify(points), index));
}

export function moveCurvePoint(
	points: readonly CurvePoint[],
	index: number,
	x: number,
	y: number,
): CurvePoint[] {
	return parse(core().moveCurvePoint(JSON.stringify(points), index, x, y));
}

export function moveCurveHandle(
	points: readonly CurvePoint[],
	index: number,
	side: HandleSide,
	offset: Vec2,
): CurvePoint[] {
	return parse(
		core().moveCurveHandle(JSON.stringify(points), index, side, JSON.stringify(offset)),
	);
}

export function setCurvePointKind(
	points: readonly CurvePoint[],
	index: number,
	kind: CurvePointKind,
): CurvePoint[] {
	return parse(core().setCurvePointKind(JSON.stringify(points), index, kind));
}

export function flipCurveX(points: readonly CurvePoint[]): CurvePoint[] {
	return parse(core().flipCurveX(JSON.stringify(points)));
}

export function flipCurveY(points: readonly CurvePoint[]): CurvePoint[] {
	return parse(core().flipCurveY(JSON.stringify(points)));
}
