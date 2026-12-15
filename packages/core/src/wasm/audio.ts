// Audio: clips decoded for analysis, the block tier run over them, and the
// stored analysis that frames read.

import type { AudioClip, AudioSet, BlockTrack } from "../../wasm/core_wasm.js";
import { core } from "./init";
import type { Asset } from "./wire";

export type { AudioClip, AudioSet, BlockTrack };

/** A WAV file's audio, read by the core. */
export function wavClip(bytes: Uint8Array): AudioClip {
	return core().AudioClip.fromWav(bytes);
}

/** Audio the page decoded: each channel's samples in turn, at `rate` Hz. */
export function pcmClip(samples: Float32Array, channels: number, rate: number): AudioClip {
	return core().AudioClip.fromChannels(samples, channels, rate);
}

export function newAudioSet(): AudioSet {
	return new (core().AudioSet)();
}

/** The block tier of `projectJson` run over every block of `clips`, by asset id. */
export function analyseAudio(projectJson: string, clips: AudioSet): BlockTrack {
	return core().analyseAudio(projectJson, clips);
}

/** The live program of `projectJson`'s block tier, serialised for the live audio worklet. */
export function liveProgram(projectJson: string): Uint8Array {
	return core().liveProgram(projectJson);
}

/** The slots `liveProgram` writes: their length, the samples and the taps and holds to read. */
export function liveLayout(projectJson: string): LiveLayout {
	return JSON.parse(core().liveLayout(projectJson)) as LiveLayout;
}

export type LiveLayout = {
	samples: number;
	/** Whether the Audio Ins read the microphone, so the live input drives the frame. */
	microphone: boolean;
	slot_len: number;
	/** The array outputs a slot holds, in order: `width` values from `offset` in the slot. */
	taps: { node: string; handle: string; offset: number; width: number }[];
	/** Each frame output's hold, in order (the slots' hold values follow the taps). */
	holds: { node: string; reduction: "Latest" | "Peak" | "Mean" }[];
};

export function trackFromBytes(bytes: Uint8Array): BlockTrack {
	return core().BlockTrack.fromBytes(bytes);
}

/** The asset of an audio file, from its clip. */
export function describeAudio(
	id: string,
	name: string,
	mime: string,
	bytes: Uint8Array,
	clip: AudioClip,
): Asset {
	return JSON.parse(core().describeAudio(id, name, mime, bytes, clip)) as Asset;
}
