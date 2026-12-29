import {
	coreMemory,
	createPlayerClock,
	type PlayerClockHandle,
	type PlayerHandle,
	type RenderPlan,
} from "$core";
import type {
	ArraySource,
	CommandMemory,
	FrameInputs,
	FrameOptions,
	MediaInfo,
	MediaSample,
	PlayerClock,
	PlayerCore,
	Presentation,
	Tracker,
	UniformEntry,
} from "$player";
import { type CompiledPlan, type PlanInput, type Renderer, uniformEntries } from "$player";

/** The `Presentation` as the core's `frame` takes it: its kind, and the surface index. */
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

/** The editor's player core: a plan's player in the core's WASM, which records the frames. */
function playerCoreOf(handle: PlayerHandle): PlayerCore {
	const arrays = JSON.parse(handle.arraySources()) as ArraySource[];
	return {
		assets: JSON.parse(handle.assetNames()) as string[],
		blockNodes: JSON.parse(handle.blockNames()) as string[],
		liveNames: JSON.parse(handle.liveNames()) as string[],
		setLive: (values: Float64Array) => {
			handle.setLive(values);
		},
		liveValues: () => handle.liveValues(),
		arrays,
		trackers: JSON.parse(handle.trackers()) as Tracker[],
		setTracking: (tracker, person, set, values) => {
			handle.setTracking(tracker, person, set, values);
		},
		trackerSmoothing: (tracker) => handle.trackerSmoothing(tracker),
		trackerSeconds: (inputs) => {
			const flat = handle.trackerSeconds(inputs.time, inputs.delta, inputs.frame);
			return Array.from({ length: flat.length / 2 }, (_, at) => ({
				seconds: flat[2 * at] ?? Number.NaN,
				smoothing: flat[2 * at + 1] ?? Number.NaN,
			}));
		},
		setBlocks: (values: Float64Array) => {
			handle.setBlocks(values);
		},
		setArrays: (values: Float32Array) => {
			handle.setArrays(values);
		},
		fork: () => playerCoreOf(handle.fork()),
		setCanvas: (width, height, maxDimension, blockAlignment) => {
			handle.setCanvas(width, height, maxDimension, blockAlignment);
		},
		setUniforms: (values: readonly UniformEntry[], update: boolean) => {
			handle.setUniforms(JSON.stringify(values), update);
		},
		setTargetFormat: (format: number) => {
			handle.setTargetFormat(format);
		},
		setMedia: (asset: number, info: MediaInfo) => {
			handle.setMedia(asset, info.width, info.height, info.duration);
		},
		setMediaVersion: (asset: number, version: number) => {
			handle.setMediaVersion(asset, version);
		},
		setMediaSamples: (asset: number, samples: readonly MediaSample[]) => {
			handle.setMediaSamples(
				asset,
				Float64Array.from(samples.flatMap(({ id, start, end }) => [id, start, end])),
			);
		},
		setDrawAll: (drawAll: boolean) => {
			handle.setDrawAll(drawAll);
		},
		setAlias: (alias: boolean) => {
			handle.setAlias(alias);
		},
		setDirect: (direct: boolean) => handle.setDirect(direct),
		invalidate: () => {
			handle.invalidate();
		},
		frame: (inputs: FrameInputs, options: FrameOptions) => {
			const [present, target] = presentCodes(options.presentation);
			handle.frame(
				inputs.time,
				inputs.delta,
				inputs.frame,
				options.colour === "display-p3",
				present,
				target,
				options.presentation.to === "surface" && options.presentation.premultiply,
				options.presentation.to === "surface" && options.presentation.held,
				options.exact,
			);
		},
		commands: (): CommandMemory => {
			const memory = coreMemory().buffer;
			const words = handle.commandsLen();
			const pointer = handle.commandsPtr();
			const dataPointer = handle.dataPtr();
			return {
				words: new Uint32Array(memory, pointer, words),
				floats: new Float32Array(memory, pointer, words),
				data: new Uint8Array(memory, dataPointer, handle.dataLen()),
			};
		},
		target: () => handle.target(),
		lost: () => {
			handle.lost();
		},
		resetState: () => {
			handle.resetState();
		},
		destroy: () => {
			handle.free();
		},
	};
}

/** The project clock of the core's WASM. */
export function playerClock(fps: number, realtime: boolean): PlayerClock {
	return clockOf(createPlayerClock(fps, realtime));
}

function clockOf(handle: PlayerClockHandle): PlayerClock {
	return {
		setTiming: (fps, realtime) => {
			handle.setTiming(fps, realtime);
		},
		tick: (elapsed) => handle.tick(elapsed),
		drawn: () => {
			handle.drawn();
		},
		seek: (time) => {
			handle.seek(time);
		},
		step: (frames) => {
			handle.step(frames);
		},
		read: () => {
			const [time = 0, delta = 0, frame = 0] = handle.read();
			return { time, delta, frame };
		},
	};
}

/**
 * A render plan as the renderer takes it. Its player is a fork, which the
 * compiled plan frees, so the plan's own handle stays valid for the caller to free.
 * The fork takes `plan.uniforms`, which can be newer than the values the player was made with.
 */
export function planInput(plan: RenderPlan): PlanInput {
	const player = playerCoreOf(plan.player.fork());
	player.setUniforms(uniformEntries(plan.uniforms), false);
	return { ...plan, player };
}

/** Compiles a render plan; the compiled plan frees the player when destroyed. */
export function compileRenderPlan(renderer: Renderer, plan: RenderPlan): Promise<CompiledPlan> {
	return renderer.compile(planInput(plan));
}
