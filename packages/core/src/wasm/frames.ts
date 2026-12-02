// Frame geometry: which frame holds what, and where each frame is drawn.

import { core } from "./init";
import type { Frame, GraphNode } from "./wire";

export type Box = { x: number; y: number; width: number; height: number };

export type FrameSize = { width: number; height: number };

/** The frames of a document: each frame, and the frame directly holding each node in one. */
export type FrameAnalysis = { frames: Map<string, Frame>; frameOf: Map<string, string> };

/** A zone's bubble, drawn for the frames that hold both its boundaries. */
export type ZoneBubble = { input: string; output: string; box: Box };

type AnalysisWire = {
	frames: Record<string, Omit<Frame, "descendants"> & { descendants: string[] }>;
	frameOf: Record<string, string>;
};

// eslint-disable-next-line @typescript-eslint/no-unnecessary-type-parameters -- the caller names the type the core writes
const parse = <T>(text: string): T => JSON.parse(text) as T;

export function analyzeFrames(nodes: readonly GraphNode[]): FrameAnalysis {
	const wire = parse<AnalysisWire>(core().analyzeFrames(JSON.stringify(nodes)));
	return {
		frames: new Map(
			Object.entries(wire.frames).map(([id, frame]) => [
				id,
				{ ...frame, descendants: new Set(frame.descendants) },
			]),
		),
		frameOf: new Map(Object.entries(wire.frameOf)),
	};
}

/**
 * Where each frame is drawn. `boxes` holds every node's box; `headers` each
 * frame's header size; `bubbles` the zones' boxes.
 */
export function frameRects(
	nodes: readonly GraphNode[],
	boxes: ReadonlyMap<string, Box>,
	headers: ReadonlyMap<string, FrameSize>,
	bubbles: readonly ZoneBubble[],
): Map<string, Box> {
	const wire = core().frameRects(
		JSON.stringify(nodes),
		JSON.stringify(Object.fromEntries(boxes)),
		JSON.stringify(Object.fromEntries(headers)),
		JSON.stringify(bubbles),
	);
	return new Map(Object.entries(parse<Record<string, Box>>(wire)));
}

/** The box enclosing every box given, or undefined for none. */
export function unionOf(boxes: readonly Box[]): Box | undefined {
	return parse<Box | null>(core().unionOf(JSON.stringify(boxes))) ?? undefined;
}

/** A frame's header size from its label and note, when it isn't measured. */
export function estimateFrameHeader(label: string, note: string | undefined): FrameSize {
	return parse(core().estimateFrameHeader(label, note));
}
