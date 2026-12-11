import type { FrameDependencies, FrameEnv, FrameProgram, FrameRef, FrameValues } from "$core";

/**
 * Evaluates a plan's frame program. The editor's source runs the program in the
 * core's WASM; an export runs the program emitted as TypeScript, so the player
 * never loads the core. `F` is the handle the plan's `frame` holds.
 */
export type FrameValuesSource<F = FrameProgram> = {
	/** The values of `program` for one frame. */
	evaluate(program: F, env: FrameEnv): FrameValues;
	/** The loops and textures the values of `refs` read. */
	dependencies(program: F, refs: Iterable<FrameRef>): FrameDependencies;
};
