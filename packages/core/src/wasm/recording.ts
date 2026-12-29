// Recordings of live values: the file written from what a host measured, its asset, and a
// playback that gives each frame's values in place of the devices. The format and the rules of
// playback are `frame-ir`'s `recording.rs`.

import type { RecordingPlayback } from "../../wasm/core_wasm.js";
import { core } from "./init";
import type { Asset } from "./wire";

export type { RecordingPlayback };

/**
 * A track of a recording: a set of numbers at its own rate. `frames` are the frames it changes at,
 * in order, and `values` the `width` channels of each change in turn.
 */
export type RecordingTrack = {
	readonly name: string;
	readonly width: number;
	readonly frames: Uint32Array;
	readonly values: Float32Array;
};

/**
 * A recording's file: `names`, the project `times` of its frames, the `values` (the column of each
 * name in turn, a value for each frame) and the `tracks`. NaN is the default of a name. Throws,
 * saying why, for what a recording can't hold.
 */
export function encodeRecording(
	names: readonly string[],
	times: Float64Array,
	values: Float32Array,
	tracks: readonly RecordingTrack[] = [],
): Uint8Array {
	const frames = new Uint32Array(tracks.reduce((n, track) => n + track.frames.length, 0));
	const channels = new Float32Array(tracks.reduce((n, track) => n + track.values.length, 0));
	let frameAt = 0;
	let channelAt = 0;
	for (const track of tracks) {
		frames.set(track.frames, frameAt);
		frameAt += track.frames.length;
		channels.set(track.values, channelAt);
		channelAt += track.values.length;
	}
	const shapes = tracks.map((track) => ({
		name: track.name,
		width: track.width,
		changes: track.frames.length,
	}));
	return core().encodeRecording(
		JSON.stringify(names),
		times,
		values,
		JSON.stringify(shapes),
		frames,
		channels,
	);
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
