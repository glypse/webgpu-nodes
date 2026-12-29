import { describe, expect, test } from "bun:test";

import type { ColorSpace } from "$core";

import type { Backend, Encoder, FrameTiming, Surface, Texture } from "./backend";
import { CanvasTarget } from "./canvas";
import type { BlockSource, FrameInputs, FrameOptions, PlayerCore, Tracker } from "./core";
import { TRACKING_STRIDE, trackingSets } from "./core";
import { MEDIA_FLAG, OP, TARGET_KIND } from "./generated/commands";
import { CompiledPlan, Renderer } from "./renderer";

const FRAME: FrameInputs = { time: 0, delta: 0, frame: 0 };

/**
 * A player core whose frames are the commands the real core records for a plan
 * with one target: a draw when `redraw` is set, a present to surface 0 when the
 * frame presents and isn't held (or the target was drawn), and nothing else.
 */
function fakeCore(
	assets: readonly string[] = [],
	blockNodes: string[] = [],
	liveNames: string[] = [],
	trackers: Tracker[] = [],
) {
	const core = {
		assets,
		blockNodes,
		liveNames,
		/** The live values the core was given, each time. */
		live: [] as number[][],
		arrays: [],
		/** How many times the block values were given. */
		blockWrites: 0,
		redraw: true,
		drawAll: false,
		/** Makes the next frame wait for a media request, before anything else. */
		waitForMedia: false,
		frames: 0,
		setCanvas: () => undefined,
		setUniforms: () => undefined,
		setTargetFormat: () => undefined,
		setMedia: () => undefined,
		setMediaVersion: () => undefined,
		setMediaSamples: () => undefined,
		setDrawAll(drawAll: boolean) {
			core.drawAll = drawAll;
		},
		setAlias: () => undefined,
		setDirect: () => false,
		invalidate: () => undefined,
		setLive(values: Float64Array) {
			core.live.push([...values]);
		},
		liveValues: () => new Float64Array(liveNames.length).fill(Number.NaN),
		setBlocks() {
			core.blockWrites += 1;
		},
		setArrays: () => undefined,
		trackers: trackers as readonly Tracker[],
		/** The sets the core was given, each time: tracker, person, set and values. */
		tracked: [] as [number, number, number, number[]][],
		setTracking(tracker: number, person: number, set: number, values: Float32Array) {
			core.tracked.push([tracker, person, set, [...values]]);
		},
		trackerSmoothing: () => Number.NaN,
		trackerSeconds: () => [],
		lost: () => undefined,
		resetState: () => undefined,
		target: () => 1,
		destroy: () => undefined,
		fork: () => fakeCore(assets) as unknown as PlayerCore,
		frame(_inputs: FrameInputs, options: FrameOptions) {
			core.frames += 1;
			const words: number[] = [];
			const at = (command: number[]) => words.push(...command);
			const presentation = options.presentation;
			const draws = core.redraw || core.drawAll;
			// The target is made with the first frame, as the real core makes it once.
			if (core.frames === 1) at([OP.createTexture, 9, 1, 8, 8, 0, 1, 0, 0]);
			if (core.waitForMedia) {
				core.waitForMedia = false;
				at([OP.requestMedia, 6, 2, 0, MEDIA_FLAG.wait, 0]);
			}
			if (draws) at([OP.draw, 10, 0, 8, 8, 0, 0, 1, 0, 1]);
			const present = presentation.to === "surface" && (draws || !presentation.held);
			if (present) at([OP.present, 7, 1, 0, TARGET_KIND.surface, 0, 1]);
			const array = Uint32Array.from(words);
			this.words = array;
			this.floats = new Float32Array(array.buffer);
		},
		words: new Uint32Array(0),
		floats: new Float32Array(0),
		commands() {
			return { words: core.words, floats: core.floats, data: new Uint8Array(0) };
		},
	};
	return core;
}

type Fake = ReturnType<typeof fakeCore>;

/** A backend counting the presents and submits its encoders make. */
function fakeBackend() {
	const counts = { presents: 0, submits: 0 };
	const instance = { kind: "render", writeUniforms: () => undefined };
	const backend = {
		onError: () => undefined,
		maxTextureDimension: 8192,
		blockAlignment: 256,
		createBlocks: () => ({
			reserve: () => ({ size: 0, release: () => undefined }),
			destroy: () => undefined,
		}),
		emptyTexture: { width: 1, height: 1, destroy: () => undefined },
		lost: new Promise(() => undefined),
		timer: undefined,
		createTexture: () => ({ width: 8, height: 8, destroy: () => undefined }),
		instantiate: () => ({
			...instance,
			record: () => ({}),
			destroy: () => undefined,
		}),
		createSurface: (): Surface => ({ configure: () => undefined, destroy: () => undefined }),
		createEncoder: (): Encoder => ({
			draw: () => undefined,
			drawSurface: () => undefined,
			dispatch: () => undefined,
			generateMips: () => undefined,
			upload: () => undefined,
			discard: () => undefined,
			present: () => {
				counts.presents += 1;
			},
		}),
		submit: () => {
			counts.submits += 1;
		},
		done: () => Promise.resolve(),
		destroy: () => undefined,
	};
	return { backend: backend as unknown as Backend, counts };
}

/** A renderer, a canvas target on a fake canvas, and a plan drawing into it with `core`. */
async function setup(core: Fake = fakeCore()) {
	const { backend, counts } = fakeBackend();
	const renderer = new Renderer(backend);
	// The renderer measures the backend's completion latency, submitting on its own
	// meanwhile; only the frames under test count.
	await renderer.framesInFlight;
	counts.presents = 0;
	counts.submits = 0;
	const canvas = { width: 0, height: 0 } as unknown as HTMLCanvasElement;
	const target = new CanvasTarget(renderer, canvas);
	const plan = new CompiledPlan(
		renderer,
		[{ program: { frame: { size: 0 }, frameValues: { size: 0 } } }] as never,
		{ passes: [], resources: [], uniforms: {}, player: core },
		0,
		false,
	);
	const size = { width: 8, height: 8 };
	target.configure(size, "srgb");
	return { renderer, counts, target, plan, core, size };
}

const SRGB: ColorSpace = "srgb";

describe("a canvas presents a plan only when what it shows changes", () => {
	test("a still is presented once, then held without a submit", async () => {
		const { counts, target, plan, core } = await setup();
		expect(await target.render(plan, FRAME)).toBe(true);
		core.redraw = false;
		expect(await target.render(plan, FRAME)).toBe(false);
		expect(await target.render(plan, FRAME)).toBe(false);
		expect(counts).toEqual({ presents: 1, submits: 1 });
	});

	test("a picture that is drawn again is presented again", async () => {
		const { counts, target, plan, core } = await setup();
		await target.render(plan, FRAME);
		core.redraw = false;
		await target.render(plan, FRAME);
		core.redraw = true;
		await target.render(plan, FRAME);
		expect(counts).toEqual({ presents: 2, submits: 2 });
	});

	test("a resize clears the canvas, so the next frame presents", async () => {
		const { counts, target, plan, core, size } = await setup();
		await target.render(plan, FRAME);
		core.redraw = false;
		expect(target.configure({ width: 16, height: 16 }, SRGB)).toBe(true);
		await target.render(plan, FRAME);
		expect(counts.presents).toBe(2);
		expect(target.configure(size, SRGB)).toBe(true);
	});

	test("a colour space change clears the canvas", async () => {
		const { counts, target, plan, core, size } = await setup();
		await target.render(plan, FRAME);
		core.redraw = false;
		expect(target.configure(size, "display-p3")).toBe(true);
		await target.render(plan, FRAME);
		expect(counts.presents).toBe(2);
	});

	test("two plans taking turns on one canvas present each time they change hands", async () => {
		const { counts, target, plan, renderer, core } = await setup();
		const other = new CompiledPlan(
			renderer,
			[{ program: { frame: { size: 0 }, frameValues: { size: 0 } } }] as never,
			{ passes: [], resources: [], uniforms: {}, player: fakeCore() },
			1,
			false,
		);
		await target.render(plan, FRAME);
		await target.render(other, FRAME);
		core.redraw = false;
		await target.render(plan, FRAME);
		expect(counts.presents).toBe(3);
	});

	test("one plan on two canvases presents each canvas when the other has shown the plan since", async () => {
		const { renderer, counts, plan, core } = await setup();
		const second = new CanvasTarget(renderer, {
			width: 0,
			height: 0,
		} as unknown as HTMLCanvasElement);
		second.configure({ width: 8, height: 8 }, SRGB);
		const first = (await setup(core)).target;
		await first.render(plan, FRAME);
		await second.render(plan, FRAME);
		core.redraw = false;
		await first.render(plan, FRAME);
		expect(counts.presents).toBe(3);
	});

	test("a frame overtaken by a later one is presented again", async () => {
		const core = fakeCore(["clip"]);
		const { renderer, counts, target, plan } = await setup(core);
		let release: () => void = () => undefined;
		const gate = new Promise<void>((resolve) => {
			release = resolve;
		});
		// The media request of the first frame waits; the second frame doesn't, so it's submitted first.
		const media = renderer.media as unknown as {
			ready: () => Promise<void>;
			texture: () => Texture;
		};
		media.ready = () => gate;
		media.texture = () => ({
			width: 1,
			height: 1,
			format: "rgba16float",
			mipLevelCount: 1,
			destroy: () => undefined,
		});
		core.waitForMedia = true;
		const first = target.render(plan, FRAME);
		const second = target.render(plan, FRAME);
		expect(await second).toBe(true);
		release();
		expect(await first).toBe(true);
		core.redraw = false;
		await target.render(plan, FRAME);
		expect(counts.presents).toBe(3);
	});

	test("a new plan of the same code presents its first frame", async () => {
		const { counts, target, plan, core } = await setup();
		await target.render(plan, FRAME);
		core.redraw = false;
		plan.update({
			passes: [],
			resources: [],
			uniforms: {},
			player: fakeCore(),
		});
		await target.render(plan, FRAME);
		expect(counts.presents).toBe(2);
	});

	test("a new canvas target on a lost context presents its first frame", async () => {
		const { renderer, counts, target, plan, core } = await setup();
		await target.render(plan, FRAME);
		core.redraw = false;
		const replaced = new CanvasTarget(renderer, {
			width: 8,
			height: 8,
		} as unknown as HTMLCanvasElement);
		replaced.configure({ width: 8, height: 8 }, SRGB);
		await replaced.render(plan, FRAME);
		expect(counts.presents).toBe(2);
	});

	test("with every draw run, each frame is presented", async () => {
		const { counts, target, plan, core } = await setup();
		plan.setDrawAll(true);
		await target.render(plan, FRAME);
		core.redraw = false;
		await target.render(plan, FRAME);
		expect(counts.presents).toBe(2);
	});

	test("block values are given to the core only when they change", async () => {
		const core = fakeCore([], ["node"]);
		const { target, plan } = await setup(core);
		let value = 0.5;
		const source: BlockSource = { hold: () => value, arrayAt: () => undefined };
		plan.setBlockSource(source);
		await target.render(plan, FRAME);
		expect(core.blockWrites).toBe(1);
		// The same values: the core keeps the ones it has, so nothing is given to it.
		await target.render(plan, FRAME);
		expect(core.blockWrites).toBe(1);
		value = 0.75;
		await target.render(plan, FRAME);
		expect(core.blockWrites).toBe(2);
	});

	test("live values are asked for by name, given only when they change, and NaN where the host has none", async () => {
		const core = fakeCore([], [], ["cursor.x", "cursor.inside"]);
		const { target, plan } = await setup(core);
		const given: { x?: number } = {};
		plan.setLiveSource((name) => (name === "cursor.x" ? given.x : undefined));
		await target.render(plan, FRAME);
		expect(core.live).toEqual([[Number.NaN, Number.NaN]]);
		await target.render(plan, FRAME);
		expect(core.live.length).toBe(1);
		given.x = 0.25;
		await target.render(plan, FRAME);
		expect(core.live).toEqual([
			[Number.NaN, Number.NaN],
			[0.25, Number.NaN],
		]);
	});

	test("a host gives a person's set to the tracker its plan lists, and a plan with none takes nothing", async () => {
		const tracker: Tracker = {
			id: "a1b2c3d4",
			source: "camera:mirror:",
			kind: "camera",
			hands: false,
			body: true,
			face: false,
			sets: [0],
			quality: "full",
			people: 1,
			gpu: true,
		};
		const core = fakeCore([], [], [], [tracker]);
		const { plan } = await setup(core);
		expect(plan.trackers).toEqual([tracker]);
		const points = new Float32Array(TRACKING_STRIDE).fill(0.5);
		plan.setTracking(0, 0, trackingSets.body, points);
		plan.setTracking(1, 0, trackingSets.body, points);
		expect(core.tracked).toEqual([[0, 0, trackingSets.body, [...points]]]);
		const none = fakeCore();
		const { plan: bare } = await setup(none);
		bare.setTracking(0, 0, trackingSets.body, points);
		expect(bare.trackers).toEqual([]);
		expect(none.tracked).toEqual([]);
	});

	test("a plan that reads no live value never asks the source", async () => {
		const { target, plan } = await setup();
		let asked = 0;
		plan.setLiveSource(() => {
			asked += 1;
			return undefined;
		});
		await target.render(plan, FRAME);
		expect(asked).toBe(0);
	});

	test("a frame that only requests media submits nothing and keeps the meter's value", async () => {
		const timing: FrameTiming = { end: () => Promise.resolve(undefined) };
		const { counts, target, plan, core } = await setup();
		await target.render(plan, FRAME, timing);
		core.redraw = false;
		expect(await target.render(plan, FRAME, timing)).toBe(false);
		expect(counts.submits).toBe(1);
	});
});
