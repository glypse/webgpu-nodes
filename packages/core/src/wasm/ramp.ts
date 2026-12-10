// Colour ramp maths: stops are edited and evaluated by the core.

import type { RampStop } from "../generated/RampStop";
import type { NodeData } from "../types";
import { core } from "./init";

export type { RampStop };

export type Vec4 = readonly [number, number, number, number];

/** A stop with its colour in linear RGB and alpha, as `evaluateRamp` takes it. */
export type RampColorStop = { position: number; color: Vec4 };

/** A ramp's enum settings, by variant value. */
export type RampModes = { interpolation: number; space: number; hue: number };

// eslint-disable-next-line @typescript-eslint/no-unnecessary-type-parameters -- the caller names the type the core writes
const parse = <T>(text: string): T => JSON.parse(text) as T;

export function addRampStop(
	stops: readonly RampStop[],
	position: number,
): { stops: RampStop[]; stop: RampStop } {
	return parse(core().addRampStop(JSON.stringify(stops), position));
}

export function newStopPosition(stops: readonly RampStop[], selected: string | undefined): number {
	return core().newStopPosition(JSON.stringify(stops), selected);
}

export function removeRampStop(stops: readonly RampStop[], id: string): RampStop[] {
	return parse(core().removeRampStop(JSON.stringify(stops), id));
}

export function moveRampStop(stops: readonly RampStop[], id: string, position: number): RampStop[] {
	return parse(core().moveRampStop(JSON.stringify(stops), id, position));
}

export function flipRamp(stops: readonly RampStop[]): RampStop[] {
	return parse(core().flipRamp(JSON.stringify(stops)));
}

export function distributeRamp(stops: readonly RampStop[]): RampStop[] {
	return parse(core().distributeRamp(JSON.stringify(stops)));
}

export function evaluateRamp(stops: readonly RampColorStop[], x: number, modes: RampModes): Vec4 {
	return parse(core().evaluateRamp(JSON.stringify(stops), x, JSON.stringify(modes)));
}

/** A colour ramp node's stops, sorted and clamped as the node holds them. */
export function colorRampStops(data: NodeData): RampStop[] {
	return parse(core().colorRampStops(JSON.stringify(data)));
}
