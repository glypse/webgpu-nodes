// Recordings of live values: the file written from what a host measured, its asset, and a
// playback that gives each frame's values in place of the devices. The format and the rules of
// playback are `frame-ir`'s `recording.rs`.

import type { RecordingPlayback } from "../../wasm/core_wasm.js";
import { core } from "./init";
import type { Asset } from "./wire";

export type { RecordingPlayback };

/**
 * A recording's file: `names`, the project `times` of its frames and the `values` (the column of
 * each name in turn, a value for each frame). NaN is the default of a name. Throws, saying why,
 * for what a recording can't hold.
 */
export function encodeRecording(
	names: readonly string[],
	times: Float64Array,
	values: Float32Array,
): Uint8Array {
	return core().encodeRecording(JSON.stringify(names), times, values);
}

/** The asset of a recording's file; throws, saying why, when it isn't a readable recording. */
export function describeRecording(id: string, name: string, bytes: Uint8Array): Asset {
	return JSON.parse(core().describeRecording(id, name, bytes)) as Asset;
}

/**
 * A recording's file, ready to play from. Throws, saying why, for a damaged one. Free it when
 * done.
 */
export function openRecording(bytes: Uint8Array): RecordingPlayback {
	return core().RecordingPlayback.fromBytes(bytes);
}
