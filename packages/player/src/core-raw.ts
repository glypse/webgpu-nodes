import type { ColorSpace } from "$core";

import type {
	CommandMemory,
	FrameInputs,
	FrameOptions,
	MediaInfo,
	PlayerClock,
	PlayerCore,
	Presentation,
	Tracker,
	UniformEntry,
} from "./core";

/**
 * `player-core.wasm`'s raw exports: one instance per player, since each keeps
 * its own state. The module is compiled once and instantiated per player.
 */

type RawExports = {
	memory: WebAssembly.Memory;
	alloc(len: number): number;
	dealloc(pointer: number, len: number): void;
	player_load(pointer: number, len: number): number;
	player_unload(): void;
	player_set_canvas(
		width: number,
		height: number,
		maxDimension: number,
		blockAlignment: number,
	): number;
	player_set_target_format(format: number): number;
	player_set_uniforms(pointer: number, len: number, update: number): number;
	player_set_media(asset: number, width: number, height: number, duration: number): number;
	player_set_media_version(asset: number, version: number): number;
	player_set_media_samples(asset: number, pointer: number, count: number): number;
	player_set_draw_all(drawAll: number): number;
	player_set_alias(alias: number): number;
	player_set_direct(direct: number): number;
	player_invalidate(): number;
	player_frame(
		time: number,
		delta: number,
		frame: number,
		colour: number,
		present: number,
		presentTarget: number,
		premultiply: number,
		held: number,
		exact: number,
	): number;
	player_commands_ptr(): number;
	player_commands_len(): number;
	player_data_ptr(): number;
	player_data_len(): number;
	player_target(): number;
	player_asset_name(asset: number, length: number): number;
	player_live_name(index: number, length: number): number;
	player_live_value(index: number): number;
	player_set_live(pointer: number, count: number): number;
	player_tracker_count(): number;
	player_tracker_fields(index: number, out: number): number;
	player_tracker_id(index: number, length: number): number;
	player_tracker_source(index: number, length: number): number;
	player_tracker_smoothing(index: number): number;
	player_set_tracking(
		tracker: number,
		person: number,
		set: number,
		pointer: number,
		count: number,
	): number;
	player_tracker_seconds(time: number, delta: number, frame: number, out: number): number;
	player_lost(): number;
	player_reset_state(): number;
	player_clock_timing(fps: number, realtime: number): number;
	player_clock_tick(elapsed: number): number;
	player_clock_drawn(): number;
	player_clock_seek(time: number): number;
	player_clock_step(frames: number): number;
	player_clock_read(out: number): void;
};

/** The codes `player_load` returns: the project file's plan, in the core's terms. */
const LOAD_NEWER_FORMAT = 3;

/** The codes `player_frame` and the others return that aren't 0. */
const ERRORS = [
	"the plan refers to something it doesn't have",
	"a loop refers to itself",
	"a size refers to a resource that isn't made yet",
	"a value has more components than a register holds",
];

function failure(code: number, what: string): Error {
	return new Error(`${what}: ${ERRORS[code - 1] ?? "the player failed"}`);
}

/** A compiled `player-core.wasm`, to instantiate for each player. */
export function compilePlayerCore(bytes: BufferSource): Promise<WebAssembly.Module> {
	return WebAssembly.compile(bytes);
}

/**
 * The uniform entries as postcard encodes `Vec<(String, Vec<f64>)>`: a
 * length, then each name and its components, all little-endian. Components are
 * f64 so i32 and u32 values arrive exact.
 */
function encodeUniforms(entries: readonly UniformEntry[]): Uint8Array {
	const encoder = new TextEncoder();
	const names = entries.map(([name]) => encoder.encode(name));
	const size = [...entries].reduce(
		(total, [, values], i) =>
			total +
			varintSize(names[i]?.length ?? 0) +
			(names[i]?.length ?? 0) +
			varintSize(values.length) +
			8 * values.length,
		varintSize(entries.length),
	);
	const bytes = new Uint8Array(size);
	const view = new DataView(bytes.buffer);
	let at = writeVarint(bytes, 0, entries.length);
	entries.forEach(([, values], i) => {
		const name = names[i] ?? new Uint8Array();
		at = writeVarint(bytes, at, name.length);
		bytes.set(name, at);
		at += name.length;
		at = writeVarint(bytes, at, values.length);
		for (const value of values) {
			view.setFloat64(at, value, true);
			at += 8;
		}
	});
	return bytes;
}

function varintSize(value: number): number {
	let size = 1;
	for (let v = value; v >= 0x80; v >>>= 7) size += 1;
	return size;
}

function writeVarint(bytes: Uint8Array, at: number, value: number): number {
	let v = value;
	let i = at;
	while (v >= 0x80) {
		bytes[i++] = (v & 0x7f) | 0x80;
		v >>>= 7;
	}
	bytes[i++] = v;
	return i;
}

function presentCodes(presentation: Presentation): [number, number] {
	switch (presentation.to) {
		case "none":
			return [0, 0];
		case "surface":
			return [1, presentation.index];
		case "readback":
			return [2, 0];
	}
}

/**
 * Loads `file` (a `project.bin`) into a new instance of `module`. Throws when the file is
 * malformed or of a newer format major version than this player reads.
 */
export function loadRawPlayer(
	module: WebAssembly.Module,
	file: Uint8Array,
): { core: PlayerCore; clock: PlayerClock } {
	const wasm = new WebAssembly.Instance(module, {}).exports as unknown as RawExports;
	const { memory } = wasm;
	const copyIn = (bytes: Uint8Array): number => {
		const pointer = wasm.alloc(bytes.length);
		new Uint8Array(memory.buffer, pointer, bytes.length).set(bytes);
		return pointer;
	};
	const loaded = copyIn(file);
	const loadCode = wasm.player_load(loaded, file.length);
	wasm.dealloc(loaded, file.length);
	if (loadCode === LOAD_NEWER_FORMAT) {
		throw new Error(
			"This project was exported by a newer version of webgpu-nodes than this player reads; export it again.",
		);
	}
	if (loadCode !== 0) {
		throw new Error(`The project file couldn't be loaded (code ${String(loadCode)}).`);
	}
	const assets = assetNames(wasm);
	const liveNames = namesOf(wasm, (index, length) => wasm.player_live_name(index, length));
	const clockOut = wasm.alloc(3 * 8);
	const trackers = trackersOf(wasm);
	// Each frame's seconds and smoothing go to this buffer: none is reserved for a plan without trackers.
	const trackerOut = trackers.length === 0 ? 0 : wasm.alloc(2 * 8 * trackers.length);

	const core: PlayerCore = {
		assets,
		// The standalone player takes no audio yet: exports with audio are refused, so these stay empty.
		blockNodes: [],
		liveNames,
		arrays: [],
		trackers,
		setTracking(tracker, person, set, values) {
			const bytes = new Uint8Array(values.buffer, values.byteOffset, values.byteLength);
			const pointer = copyIn(bytes);
			wasm.player_set_tracking(tracker, person, set, pointer, values.length);
			wasm.dealloc(pointer, bytes.length);
		},
		trackerSmoothing: (tracker) => wasm.player_tracker_smoothing(tracker),
		trackerSeconds(inputs) {
			if (trackers.length === 0) return [];
			wasm.player_tracker_seconds(inputs.time, inputs.delta, inputs.frame, trackerOut);
			const values = new Float64Array(memory.buffer, trackerOut, 2 * trackers.length);
			return trackers.map((_, at) => ({
				seconds: values[2 * at] ?? Number.NaN,
				smoothing: values[2 * at + 1] ?? Number.NaN,
			}));
		},
		liveValues: () =>
			Float64Array.from(liveNames, (_name, index) => wasm.player_live_value(index)),
		setLive(values) {
			if (values.length === 0) return;
			const bytes = new Uint8Array(values.buffer, values.byteOffset, values.byteLength);
			const pointer = copyIn(bytes);
			wasm.player_set_live(pointer, values.length);
			wasm.dealloc(pointer, bytes.length);
		},
		setBlocks(values) {
			if (values.length !== 0) throw new Error("Audio values aren't in exports yet.");
		},
		setArrays(values) {
			if (values.length !== 0) throw new Error("Audio arrays aren't in exports yet.");
		},
		fork: () => loadRawPlayer(module, file).core,
		setCanvas(width, height, maxDimension, blockAlignment) {
			wasm.player_set_canvas(width, height, maxDimension, blockAlignment);
		},
		setUniforms(values, update) {
			const bytes = encodeUniforms(values);
			const pointer = copyIn(bytes);
			const code = wasm.player_set_uniforms(pointer, bytes.length, update ? 1 : 0);
			wasm.dealloc(pointer, bytes.length);
			if (code !== 0) throw failure(code, "The uniforms");
		},
		setTargetFormat(format) {
			const code = wasm.player_set_target_format(format);
			if (code !== 0)
				throw new Error(`The frame can't be drawn in format ${String(format)}.`);
		},
		setMedia(asset: number, info: MediaInfo) {
			wasm.player_set_media(asset, info.width, info.height, info.duration);
		},
		setMediaVersion(asset, version) {
			wasm.player_set_media_version(asset, version);
		},
		setMediaSamples(asset, samples) {
			const values = Float64Array.from(
				samples.flatMap(({ id, start, end }) => [id, start, end]),
			);
			const pointer = wasm.alloc(values.byteLength);
			new Float64Array(memory.buffer, pointer, values.length).set(values);
			wasm.player_set_media_samples(asset, pointer, samples.length);
			wasm.dealloc(pointer, values.byteLength);
		},
		setDrawAll(drawAll) {
			wasm.player_set_draw_all(drawAll ? 1 : 0);
		},
		setAlias(alias) {
			wasm.player_set_alias(alias ? 1 : 0);
		},
		setDirect(direct) {
			return wasm.player_set_direct(direct ? 1 : 0) === 1;
		},
		invalidate() {
			wasm.player_invalidate();
		},
		frame(inputs: FrameInputs, options: FrameOptions) {
			const [present, target] = presentCodes(options.presentation);
			const premultiply =
				options.presentation.to === "surface" && options.presentation.premultiply;
			const code = wasm.player_frame(
				inputs.time,
				inputs.delta,
				inputs.frame,
				colourCode(options.colour),
				present,
				target,
				premultiply ? 1 : 0,
				options.presentation.to === "surface" && options.presentation.held ? 1 : 0,
				options.exact ? 1 : 0,
			);
			if (code !== 0) throw failure(code, "The frame");
		},
		commands(): CommandMemory {
			const buffer = memory.buffer;
			const pointer = wasm.player_commands_ptr();
			const count = wasm.player_commands_len();
			const dataPointer = wasm.player_data_ptr();
			const dataLength = wasm.player_data_len();
			return {
				words: new Uint32Array(buffer, pointer, count),
				floats: new Float32Array(buffer, pointer, count),
				data: new Uint8Array(buffer, dataPointer, dataLength),
			};
		},
		target: () => wasm.player_target(),
		lost() {
			wasm.player_lost();
		},
		resetState() {
			wasm.player_reset_state();
		},
		destroy() {
			wasm.player_unload();
		},
	};

	const clock: PlayerClock = {
		setTiming: (fps, realtime) => {
			wasm.player_clock_timing(fps, realtime ? 1 : 0);
		},
		tick: (elapsed) => wasm.player_clock_tick(elapsed) !== 0,
		drawn: () => {
			wasm.player_clock_drawn();
		},
		seek: (time) => {
			wasm.player_clock_seek(time);
		},
		step: (frames) => {
			wasm.player_clock_step(frames);
		},
		read() {
			wasm.player_clock_read(clockOut);
			const [time = 0, delta = 0, frame = 0] = new Float64Array(memory.buffer, clockOut, 3);
			return { time, delta, frame };
		},
	};
	return { core, clock };
}

/** The asset ids the plan names, read from the core's memory. */
function assetNames(wasm: RawExports): string[] {
	return namesOf(wasm, (index, length) => wasm.player_asset_name(index, length));
}

/** The names the core lists by index, read from its memory until it has no more. */
function namesOf(wasm: RawExports, nameAt: (index: number, length: number) => number): string[] {
	const decoder = new TextDecoder();
	const lengthOut = wasm.alloc(4);
	const names: string[] = [];
	for (let asset = 0; ; asset++) {
		const pointer = nameAt(asset, lengthOut);
		if (pointer === 0) break;
		const length = new Uint32Array(wasm.memory.buffer, lengthOut, 1)[0] ?? 0;
		names.push(decoder.decode(new Uint8Array(wasm.memory.buffer, pointer, length)));
	}
	wasm.dealloc(lengthOut, 4);
	return names;
}

const TRACKER_KINDS = ["camera", "video", "image"] as const;
const TRACKER_QUALITIES = ["lite", "full", "heavy"] as const;

/** The trackers the plan runs, read from the core's memory: `setTracking` numbers them by their place. */
function trackersOf(wasm: RawExports): Tracker[] {
	const count = wasm.player_tracker_count();
	const fieldsOut = wasm.alloc(8 * 8);
	const lengthOut = wasm.alloc(4);
	const decoder = new TextDecoder();
	const trackers: Tracker[] = [];
	for (let index = 0; index < count; index++) {
		wasm.player_tracker_fields(index, fieldsOut);
		const [kind, hands, body, face, quality, people, gpu, setBits] = new Float64Array(
			wasm.memory.buffer,
			fieldsOut,
			8,
		);
		const text = (nameAt: (index: number, length: number) => number): string => {
			const pointer = nameAt(index, lengthOut);
			const length = new Uint32Array(wasm.memory.buffer, lengthOut, 1)[0] ?? 0;
			return decoder.decode(new Uint8Array(wasm.memory.buffer, pointer, length));
		};
		const bits = setBits ?? 0;
		trackers.push({
			id: text((i, length) => wasm.player_tracker_id(i, length)),
			source: text((i, length) => wasm.player_tracker_source(i, length)),
			kind: TRACKER_KINDS[kind ?? 0] ?? "camera",
			hands: hands === 1,
			body: body === 1,
			face: face === 1,
			sets: Array.from({ length: 32 }, (_, set) => set).filter(
				(set) => ((bits >>> set) & 1) === 1,
			),
			quality: TRACKER_QUALITIES[quality ?? 0] ?? "full",
			people: people ?? 1,
			gpu: gpu === 1,
		});
	}
	wasm.dealloc(fieldsOut, 8 * 8);
	wasm.dealloc(lengthOut, 4);
	return trackers;
}

function colourCode(colour: ColorSpace): number {
	return colour === "display-p3" ? 1 : 0;
}
