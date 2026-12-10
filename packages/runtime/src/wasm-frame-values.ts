import { evaluateFrame, frameDependencies } from "$core";
import type { FrameValuesSource } from "$player";

/** Frame programs run in the core's WASM, which the editor loads. */
export const wasmFrameValues: FrameValuesSource = {
	evaluate: evaluateFrame,
	dependencies: frameDependencies,
};
