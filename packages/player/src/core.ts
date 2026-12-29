import type { ColorSpace } from "$core";

/**
 * The player core: a plan's frames, recorded as commands by `player-core`. The
 * editor's core WASM and the standalone `player-core.wasm` both implement it.
 */

/** Frames per second, and whether time follows the wall clock. */
export type Timing = { fps: number; realtime: boolean };

export type FrameInputs = {
	/** Seconds since the start. */
	time: number;
	/** Seconds since the previous frame. */
	delta: number;
	/** Index of the frame since the start. */
	frame: number;
};

/**
 * Where a frame goes: a canvas surface by index, a texture read back, or nowhere (a simulation step).
 * `held` says the surface already shows the frame's result, so the present is left out unless a
 * draw of the frame rewrites what it shows.
 */
export type Presentation =
	| { to: "none" }
	| { to: "surface"; index: number; premultiply: boolean; held: boolean }
	| { to: "readback" };

export type FrameOptions = {
	colour: ColorSpace;
	presentation: Presentation;
	/** Whether the media each draw reads is decoded before its draw, rather than the last frame standing in. */
	exact: boolean;
};

/** A uniform's name and its components. */
export type UniformEntry = [name: string, values: number[]];

/** The memory a frame's commands and blocks are in: views valid until the next call into the core. */
export type CommandMemory = {
	/** The command list, as words; `floats` is the same memory, for the float fields. */
	readonly words: Uint32Array;
	readonly floats: Float32Array;
	/** The data region the commands' byte offsets are into. */
	readonly data: Uint8Array;
};

/** What a frame needs of a tracker: the seconds of its video the frame shows, and its smoothing. NaN where not given. */
export type TrackerFrame = { seconds: number; smoothing: number };

export type MediaInfo = { width: number; height: number; duration: number };

/** A decoded sample of a video the host holds: its id, which it never gives another, and the video seconds it covers. */
export type MediaSample = { id: number; start: number; end: number };

/** A block array the plan writes each frame, by the block node and output it reads. */
export type ArraySource = { node: string; handle: string; length: number };

/**
 * A tracker the plan reads, as `Renderer.trackers` lists it: what the host's tracking has to run
 * for this plan. `setTracking` numbers trackers by their place in the list.
 */
export type Tracker = {
	/** Names the tracker in the plan's live values (`track.<id>...`). */
	readonly id: string;
	/** The media the tracker looks at, as a plan lists it among its assets. */
	readonly source: string;
	readonly kind: "camera" | "video" | "image";
	readonly hands: boolean;
	readonly body: boolean;
	readonly face: boolean;
	/** The sets of points the plan reads from it, as `trackingSets` numbers them. */
	readonly sets: readonly number[];
	readonly quality: "lite" | "full" | "heavy";
	/** The most people to follow, 1 to 4. */
	readonly people: number;
	/** Whether the tracking runs on the graphics card, else the processor. */
	readonly gpu: boolean;
};

/** The sets of a tracked person, as `setTracking` numbers them. */
export const trackingSets = {
	body: 0,
	leftHand: 1,
	rightHand: 2,
	face: 3,
	expression: 4,
} as const;

/** Numbers per point of a set that `setTracking` takes: x, y, depth, confidence, seen, and metres x, y, z. */
export const TRACKING_STRIDE = 8;

/**
 * The block-rate values a frame reads, from an audio analysis, at a frame's
 * time: a Block to Frame's value, and an array as the last block that has ended.
 */
export type BlockSource = {
	hold(node: string, time: number, delta: number): number;
	arrayAt(node: string, handle: string, time: number): Float32Array | undefined;
};

/**
 * The live values a frame reads, by name (`cursor.x`: the core's table says what names there are
 * and what each is): the value the host measured, or `undefined` for the default.
 */
export type LiveValueSource = (name: string) => number | undefined;

export type PlayerCore = {
	/** The asset ids, by the number media requests name them with. */
	readonly assets: readonly string[];
	setCanvas(width: number, height: number, maxDimension: number, blockAlignment: number): void;
	/** Replace every uniform, or with `update`, change only those named. */
	setUniforms(values: readonly UniformEntry[], update: boolean): void;
	/** Sets the format the frame is drawn into, by its index in `FORMATS`. */
	setTargetFormat(format: number): void;
	setMedia(asset: number, info: MediaInfo): void;
	/** Tells an asset's pixels may have changed: `version` differs from the last one then. */
	setMediaVersion(asset: number, version: number): void;
	/**
	 * The decoded samples of a video asset, in order. A video's draws read by the
	 * time show one sample, so they run again only when that sample changes.
	 */
	setMediaSamples(asset: number, samples: readonly MediaSample[]): void;
	/**
	 * Run every draw of every frame, rather than only those whose results have
	 * changed and are read: for timing draws.
	 */
	setDrawAll(drawAll: boolean): void;
	/**
	 * Whether a pass that only copies a loop's result is left out, the texture handed over
	 * instead (on by default). The pictures are the same either way; tests compare them.
	 */
	setAlias(alias: boolean): void;
	/**
	 * Asks for direct drawing: a frame presenting to a surface draws the last pass
	 * straight into it. Returns whether it's on, which needs a plan with such a pass.
	 */
	setDirect(direct: boolean): boolean;
	/** Makes the next frame run every draw, after a frame's commands weren't carried out. */
	invalidate(): void;
	/** The Block to Frame nodes the frame reads, in the order `setBlocks` takes their values. */
	readonly blockNodes: readonly string[];
	/** The block arrays the plan writes, in the order `setArrays` takes them. */
	readonly arrays: readonly ArraySource[];
	/** The live values the frame reads, in the order `setLive` takes their values: none when no node reads one. */
	readonly liveNames: readonly string[];
	/** The trackers the plan reads, in the order `setTracking` numbers them: none when no node reads one. */
	readonly trackers: readonly Tracker[];
	setBlocks(values: Float64Array): void;
	/**
	 * One person's one set of a tracker: `set` is a `trackingSets` value, `values` its points, each
	 * `TRACKING_STRIDE` numbers (the expressions one each), or empty when the person isn't seen.
	 */
	setTracking(tracker: number, person: number, set: number, values: Float32Array): void;
	/** A tracker's smoothing, from 0 to 1, for the last frame recorded: NaN before the first. */
	trackerSmoothing(tracker: number): number;
	/**
	 * Each tracker's video seconds and smoothing for a frame with `inputs`, in the order of `trackers`
	 * (`TrackerFrame`). Records nothing.
	 */
	trackerSeconds(inputs: FrameInputs): readonly TrackerFrame[];
	/** The live values, in the order of `liveNames`: NaN where the host has none, which is the default. */
	setLive(values: Float64Array): void;
	/** The live values the plan reads now, in the order of `liveNames`: what `setLive` gave, or the defaults. */
	liveValues(): Float64Array;
	/** The arrays' values, one after another, each `length` long. */
	setArrays(values: Float32Array): void;
	/** Records the commands of a frame. Throws when the plan can't be drawn. */
	frame(inputs: FrameInputs, options: FrameOptions): void;
	/** The commands of the last frame, as views on the core's memory. */
	commands(): CommandMemory;
	/** The texture the last frame was drawn into. */
	target(): number;
	/** Makes the next frame recreate every texture, as after a lost context. */
	lost(): void;
	resetState(): void;
	/** Another core of the same plan, with its own textures, uniforms and simulation state. */
	fork(): PlayerCore;
	destroy(): void;
};

/** The project clock. It outlives plans, so a new plan keeps the time. */
export type PlayerClock = {
	setTiming(fps: number, realtime: boolean): void;
	/** Advances by `elapsed` seconds; true when a frame is due. */
	tick(elapsed: number): boolean;
	/** The current frame was drawn. */
	drawn(): void;
	seek(time: number): void;
	step(frames: number): void;
	read(): FrameInputs;
};
