import type { FrameDependencies, FrameEnv, FrameProgram, FrameRef, FrameValues } from "$core";

/**
 * Evaluates a plan's frame program. The editor's source runs the program in the
 * core's WASM; an export runs the program emitted as TypeScript, so the player
 * never loads the core.
 */
export type FrameValuesSource = {
	/** The values of `program` for one frame. */
	evaluate(program: FrameProgram, env: FrameEnv): FrameValues;
	/** The loops and textures the values of `refs` read. */
	dependencies(program: FrameProgram, refs: Iterable<FrameRef>): FrameDependencies;
};
