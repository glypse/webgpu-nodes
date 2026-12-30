import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { inflateRawSync } from "node:zlib";

import { freeFrameProgram, GraphModel, type GraphProject, type RenderPlan } from "./index";
import { coreMemory, initCore } from "./wasm/init";

/**
 * The player binary a shipped export runs (`player-wasm/player-core*.wasm`), loaded from the
 * exporter's `project.bin`, and the core's own PlayerCore for the same plan. Both record the same
 * frames, so every frame's command words and data bytes must be equal.
 *
 * Both run at the plan's default uniforms: the exporter shortens uniform names in the file, so
 * uniforms set by the plan's names don't reach the shipped player.
 */

await initCore();

type Shipped = {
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
	player_set_media(asset: number, width: number, height: number, duration: number): number;
	player_frame(
		time: number,
		delta: number,
		frame: number,
		colour: number,
		present: number,
		target: number,
		premultiply: number,
		held: number,
		exact: number,
	): number;
	player_commands_ptr(): number;
	player_commands_len(): number;
	player_data_ptr(): number;
	player_data_len(): number;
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
};

/** One frame as recorded: its command words and the data region they read. */
type Recorded = { words: Uint32Array; data: Uint8Array };

/** A frame to play: its inputs and the colour space it's drawn in. */
type Step = { time: number; delta: number; frame: number; displayP3: boolean };

/** Frames at a steady rate, a seek back to an earlier time, and a colour space change. */
const ONCE: Step[] = [
	{ time: 0, delta: 0, frame: 0, displayP3: false },
	{ time: 1 / 60, delta: 1 / 60, frame: 1, displayP3: false },
	{ time: 2 / 60, delta: 1 / 60, frame: 2, displayP3: false },
	{ time: 0.5, delta: 1 / 60, frame: 30, displayP3: false },
	{ time: 0.25, delta: 1 / 60, frame: 15, displayP3: false },
	{ time: 0.25, delta: 1 / 60, frame: 15, displayP3: true },
	{ time: 0.25 + 1 / 60, delta: 1 / 60, frame: 16, displayP3: true },
];

/** The sequence played twice over, so the second pass runs on the state the first left. */
const STEPS: Step[] = [...ONCE, ...ONCE];

/** The canvas every run draws into, and the media every asset reports. */
const CANVAS = {
	width: 640,
	height: 360,
	maxDimension: 8192,
	blockAlignment: 16,
};
const MEDIA = { width: 64, height: 48, duration: 2.5 };

/** The frame is read back as pixels, as a preview of an export draws it. */
const PRESENT = 2;

const PLAYER_BINARIES = ["player-core.wasm", "player-core-compute.wasm"];
const FIXTURES = join(import.meta.dir, "../../../fixtures");
const PLAYER_WASM = join(import.meta.dir, "../player-wasm");

const FIXTURE_PATHS: [name: string, path: string][] = [
	["perf-demo", "perf/demo.json"],
	["perf-large", "perf/large.json"],
	["frame-graph-maths", "frame-graph-maths/project.json"],
];

/** The project file the exporter writes for the model, as `project.bin` holds it. */
async function exportedProjectFile(model: GraphModel): Promise<Uint8Array> {
	const result = await model.exportProject({
		tag: "pc-check",
		renderers: ["webgpu"],
		language: "typescript",
		mode: "npm",
		framework: null,
	});
	const file = result.files.find((f) => f.path === "project.bin");
	if (!file || typeof file.contents === "string") {
		throw new Error("the export has no project.bin");
	}
	const bytes = file.contents;
	// A compressed file is `WGNZ` and then deflate-raw, as the player reads it.
	if (new TextDecoder().decode(bytes.subarray(0, 4)) === "WGNZ") {
		return new Uint8Array(inflateRawSync(bytes.subarray(4)));
	}
	return bytes;
}

/** The next float32 above `x`: the precision a frame's time is kept at in the program's inputs. */
function nextFloat32(x: number): number {
	const float = new Float32Array([x]);
	const bits = new Uint32Array(float.buffer);
	bits[0] = (bits[0] ?? 0) + (x >= 0 ? 1 : -1);
	return float[0] ?? x;
}

/** The shipped player, instantiated from the first binary that loads the project (the compute tier when the base can't). */
async function loadShipped(file: Uint8Array): Promise<Shipped> {
	let lastCode = 0;
	for (const binary of PLAYER_BINARIES) {
		const { instance } = await WebAssembly.instantiate(readFileSync(join(PLAYER_WASM, binary)));
		const wasm = instance.exports as unknown as Shipped;
		const pointer = wasm.alloc(file.length);
		new Uint8Array(wasm.memory.buffer, pointer, file.length).set(file);
		lastCode = wasm.player_load(pointer, file.length);
		wasm.dealloc(pointer, file.length);
		if (lastCode === 0) return wasm;
	}
	throw new Error(`the player couldn't load the project (code ${String(lastCode)})`);
}

/** Plays `STEPS` on the shipped player, recording each frame. */
function playShipped(wasm: Shipped, assets: number): Recorded[] {
	expect(
		wasm.player_set_canvas(
			CANVAS.width,
			CANVAS.height,
			CANVAS.maxDimension,
			CANVAS.blockAlignment,
		),
	).toBe(0);
	for (let asset = 0; asset < assets; asset++) {
		expect(wasm.player_set_media(asset, MEDIA.width, MEDIA.height, MEDIA.duration)).toBe(0);
	}
	return STEPS.map((step) => {
		const code = wasm.player_frame(
			step.time,
			step.delta,
			step.frame,
			step.displayP3 ? 1 : 0,
			PRESENT,
			0,
			0,
			0,
			1,
		);
		expect(code).toBe(0);
		const words = new Uint32Array(
			wasm.memory.buffer,
			wasm.player_commands_ptr(),
			wasm.player_commands_len(),
		).slice();
		const data = new Uint8Array(
			wasm.memory.buffer,
			wasm.player_data_ptr(),
			wasm.player_data_len(),
		).slice();
		return { words, data };
	});
}

/** Plays `STEPS` on a core PlayerCore, recording each frame. `timeOf` gives each step's time. */
function playCore(
	core: RenderPlan["player"],
	assets: number,
	timeOf: (index: number) => number,
): Recorded[] {
	core.setCanvas(CANVAS.width, CANVAS.height, CANVAS.maxDimension, CANVAS.blockAlignment);
	for (let asset = 0; asset < assets; asset++) {
		core.setMedia(asset, MEDIA.width, MEDIA.height, MEDIA.duration);
	}
	return STEPS.map((step, index) => {
		core.frame(
			timeOf(index),
			step.delta,
			step.frame,
			step.displayP3,
			PRESENT,
			0,
			false,
			false,
			true,
		);
		const memory = coreMemory();
		const words = new Uint32Array(
			memory.buffer,
			core.commandsPtr(),
			core.commandsLen(),
		).slice();
		const data = new Uint8Array(memory.buffer, core.dataPtr(), core.dataLen()).slice();
		return { words, data };
	});
}

/** The first frame whose command words or data bytes differ, as a message; undefined when none do. */
function firstDifference(shipped: Recorded[], core: Recorded[]): string | undefined {
	if (core.length !== shipped.length) {
		return `${String(shipped.length)} frames, not ${String(core.length)}`;
	}
	for (let frame = 0; frame < shipped.length; frame++) {
		const a = shipped[frame];
		const b = core[frame];
		if (!a || !b) return `frame ${String(frame)} is missing`;
		if (a.words.length !== b.words.length) {
			return `frame ${String(frame)}: ${String(a.words.length)} command words, not ${String(b.words.length)}`;
		}
		const word = a.words.findIndex((w, i) => w !== b.words[i]);
		if (word >= 0) return `frame ${String(frame)}: command word ${String(word)} differs`;
		if (a.data.length !== b.data.length) {
			return `frame ${String(frame)}: ${String(a.data.length)} data bytes, not ${String(b.data.length)}`;
		}
		const byte = a.data.findIndex((x, i) => x !== b.data[i]);
		if (byte >= 0) return `frame ${String(frame)}: data byte ${String(byte)} differs`;
	}
	return undefined;
}

/** Loads one fixture on both players: the export's project file on the shipped one, the plan on the core's. */
async function setUp(path: string) {
	const project = JSON.parse(readFileSync(join(FIXTURES, path), "utf8")) as GraphProject;
	const model = new GraphModel(project);
	// The export's plan (`export::plan_options` in shader-graph): the root's props are its only uniforms.
	const plan = model.renderPlan({
		uniformScopes: model.editableScopes(),
		interfaceOnly: true,
	});
	const shipped = await loadShipped(await exportedProjectFile(model));
	const assets = (JSON.parse(plan.player.assetNames()) as string[]).length;
	return {
		plan,
		assets,
		shipped,
		dispose() {
			shipped.player_unload();
			plan.player.free();
			freeFrameProgram(plan.frame);
			model.dispose();
		},
	};
}

describe("the shipped player matches the core's PlayerCore", () => {
	for (const [name, path] of FIXTURE_PATHS) {
		test(name, async () => {
			const set = await setUp(path);
			try {
				const shipped = playShipped(set.shipped, set.assets);
				const core = playCore(set.plan.player, set.assets, (i) => STEPS[i]?.time ?? 0);
				expect(shipped[0]?.words.length ?? 0).toBeGreaterThan(0);
				expect(firstDifference(shipped, core)).toBeUndefined();
			} finally {
				set.dispose();
			}
		});
	}

	test("a frame time one float32 ulp apart is caught", async () => {
		const set = await setUp("perf/demo.json");
		try {
			const shipped = playShipped(set.shipped, set.assets);
			// A fork is a second core player of the same plan, with fresh state.
			const fork = set.plan.player.fork();
			try {
				const core = playCore(fork, set.assets, (i) =>
					i === 1 ? nextFloat32(STEPS[i]?.time ?? 0) : (STEPS[i]?.time ?? 0),
				);
				expect(firstDifference(shipped, core)).toBeDefined();
			} finally {
				fork.free();
			}
		} finally {
			set.dispose();
		}
	});
});

/** A tracker as the core's `trackers()` lists it. */
type Listed = {
	id: string;
	source: string;
	kind: string;
	hands: boolean;
	body: boolean;
	face: boolean;
	sets: number[];
	quality: string;
	people: number;
	gpu: boolean;
};

/** The trackers the shipped player lists, read from its memory as `Listed`. */
function shippedTrackers(wasm: Shipped): Listed[] {
	const decoder = new TextDecoder();
	const lengthOut = wasm.alloc(4);
	const fields = wasm.alloc(8 * 8);
	const text = (nameAt: (index: number, length: number) => number, index: number): string => {
		const pointer = nameAt(index, lengthOut);
		const length = new Uint32Array(wasm.memory.buffer, lengthOut, 1)[0] ?? 0;
		return decoder.decode(new Uint8Array(wasm.memory.buffer, pointer, length));
	};
	const kinds = ["camera", "video", "image"];
	const qualities = ["lite", "full", "heavy"];
	const listed: Listed[] = [];
	for (let index = 0; index < wasm.player_tracker_count(); index++) {
		expect(wasm.player_tracker_fields(index, fields)).toBe(0);
		const [kind, hands, body, face, quality, people, gpu, bits] = new Float64Array(
			wasm.memory.buffer,
			fields,
			8,
		);
		listed.push({
			id: text((i, length) => wasm.player_tracker_id(i, length), index),
			source: text((i, length) => wasm.player_tracker_source(i, length), index),
			kind: kinds[kind ?? 0] ?? "",
			hands: hands === 1,
			body: body === 1,
			face: face === 1,
			sets: Array.from({ length: 32 }, (_, set) => set).filter(
				(set) => (((bits ?? 0) >>> set) & 1) === 1,
			),
			quality: qualities[quality ?? 0] ?? "",
			people: people ?? 0,
			gpu: gpu === 1,
		});
	}
	wasm.dealloc(fields, 8 * 8);
	wasm.dealloc(lengthOut, 4);
	return listed;
}

/** The points a tracker's sets are given: enough for every point of a set, all different. */
const POINTS = Float32Array.from({ length: 8 * 40 }, (_, k) => ((k * 37) % 101) / 101);

/** Gives one person's one set of a tracker: the tracker's place, person, set and points. */
type Give = (tracker: number, person: number, set: number, values: Float32Array) => void;

/** Person 0 is seen at every set of every tracker, person 1 is not seen (its sets are empty). */
function giveTracking(trackers: readonly Listed[], give: Give): void {
	trackers.forEach((tracker, index) => {
		for (const set of tracker.sets) {
			give(index, 0, set, POINTS);
			give(index, 1, set, new Float32Array());
		}
	});
}

function shippedGive(wasm: Shipped): Give {
	return (tracker, person, set, values) => {
		const bytes = new Uint8Array(values.buffer, values.byteOffset, values.byteLength);
		const pointer = wasm.alloc(bytes.length);
		new Uint8Array(wasm.memory.buffer, pointer, bytes.length).set(bytes);
		expect(wasm.player_set_tracking(tracker, person, set, pointer, values.length)).toBe(0);
		wasm.dealloc(pointer, bytes.length);
	};
}

/** Each tracker's seconds and smoothing for a frame, as pairs, from the shipped player. */
function shippedSeconds(wasm: Shipped, count: number, step: Step): number[] {
	const out = wasm.alloc(16 * count);
	expect(wasm.player_tracker_seconds(step.time, step.delta, step.frame, out)).toBe(0);
	const values = new Float64Array(wasm.memory.buffer, out, 2 * count).slice();
	wasm.dealloc(out, 16 * count);
	return Array.from(values);
}

/** A tracking fixture with its camera replaced by the `greys` video of the video fixtures. */
function videoTrackerProject(): GraphProject {
	const tracking = readJson("gpu/tracking-point/project.json");
	const video = readJson("gpu/video-frames/project.json");
	const nodes = tracking.definitions.__root__.nodes.map((node) =>
		node.id === "cam"
			? {
					id: "cam",
					type: "video",
					data: {
						asset: "greys",
						playback: { start: 0, speed: 1, end: "hold" },
					},
					position: node.position,
				}
			: node,
	);
	return {
		...tracking,
		assets: video.assets,
		definitions: {
			...tracking.definitions,
			__root__: { ...tracking.definitions.__root__, nodes },
		},
	} as unknown as GraphProject;
}

type ProjectShape = {
	assets: unknown[];
	definitions: {
		__root__: {
			nodes: { id: string; type: string; data: unknown; position: unknown }[];
		};
	};
};

function readJson(path: string): ProjectShape {
	return JSON.parse(readFileSync(join(FIXTURES, path), "utf8")) as ProjectShape;
}

/**
 * Gives the same points to both players, then plays the frames and compares the trackers, each
 * frame's seconds and smoothing, and every frame's commands and data.
 */
async function compareTracking(project: GraphProject): Promise<void> {
	const model = new GraphModel(project);
	const plan = model.renderPlan({
		uniformScopes: model.editableScopes(),
		interfaceOnly: true,
	});
	const shipped = await loadShipped(await exportedProjectFile(model));
	const assets = (JSON.parse(plan.player.assetNames()) as string[]).length;
	try {
		const trackers = JSON.parse(plan.player.trackers()) as Listed[];
		expect(trackers.length).toBeGreaterThan(0);
		expect(shippedTrackers(shipped)).toEqual(trackers);

		giveTracking(trackers, shippedGive(shipped));
		giveTracking(trackers, (tracker, person, set, values) =>
			plan.player.setTracking(tracker, person, set, values),
		);

		const shippedFrames = playShipped(shipped, assets);
		const coreFrames = playCore(plan.player, assets, (i) => STEPS[i]?.time ?? 0);
		expect(shippedFrames[0]?.words.length ?? 0).toBeGreaterThan(0);
		expect(firstDifference(shippedFrames, coreFrames)).toBeUndefined();

		for (const step of STEPS) {
			const core = Array.from(plan.player.trackerSeconds(step.time, step.delta, step.frame));
			expect(shippedSeconds(shipped, trackers.length, step)).toEqual(core);
		}
		trackers.forEach((_, index) => {
			expect(shipped.player_tracker_smoothing(index)).toEqual(
				plan.player.trackerSmoothing(index),
			);
		});
	} finally {
		shipped.player_unload();
		plan.player.free();
		freeFrameProgram(plan.frame);
		model.dispose();
	}
}

describe("the shipped player's trackers match the core's", () => {
	for (const name of ["tracking-point", "tracking-expression", "tracking-metres-seen"]) {
		test(name, async () => {
			await compareTracking(readJson(`gpu/${name}/project.json`) as unknown as GraphProject);
		});
	}

	// Body Points is a compute buffer: a component export refuses compute passes, so there is no
	// shipped player to compare with. The refusal is what this checks.
	test("tracking-buffer is refused by the component export", async () => {
		const model = new GraphModel(
			readJson("gpu/tracking-buffer/project.json") as unknown as GraphProject,
		);
		try {
			await expect(exportedProjectFile(model)).rejects.toThrow(
				"a Custom Element can't run it",
			);
		} finally {
			model.dispose();
		}
	});

	test("a video tracker", async () => {
		await compareTracking(videoTrackerProject());
	});

	test("a tracker the plan doesn't have is answered, not failed", async () => {
		const project = readJson("gpu/tracking-point/project.json") as unknown as GraphProject;
		const model = new GraphModel(project);
		const plan = model.renderPlan({
			uniformScopes: model.editableScopes(),
			interfaceOnly: true,
		});
		const shipped = await loadShipped(await exportedProjectFile(model));
		try {
			const past = shipped.player_tracker_count();
			expect(past).toBeGreaterThan(0);
			const fields = shipped.alloc(8 * 8);
			const length = shipped.alloc(4);
			expect(shipped.player_tracker_fields(past, fields)).toBe(1);
			expect(shipped.player_tracker_id(past, length)).toBe(0);
			expect(new Uint32Array(shipped.memory.buffer, length, 1)[0]).toBe(0);
			expect(shipped.player_tracker_source(past, length)).toBe(0);
			expect(shipped.player_tracker_smoothing(past)).toBeNaN();
			expect(shipped.player_set_tracking(past, 0, 0, fields, 0)).toBe(0);
			shipped.dealloc(fields, 8 * 8);
			shipped.dealloc(length, 4);
		} finally {
			shipped.player_unload();
			plan.player.free();
			freeFrameProgram(plan.frame);
			model.dispose();
		}
	});
});

describe("nextFloat32", () => {
	test("is the next float32 above", () => {
		expect(nextFloat32(0.5)).toBe(0.5 + 2 ** -24);
		expect(nextFloat32(0.25)).toBeGreaterThan(0.25);
	});
});
