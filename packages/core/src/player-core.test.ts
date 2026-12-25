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
const CANVAS = { width: 640, height: 360, maxDimension: 8192, blockAlignment: 16 };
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
	const plan = model.renderPlan({ uniformScopes: model.editableScopes(), interfaceOnly: true });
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

describe("nextFloat32", () => {
	test("is the next float32 above", () => {
		expect(nextFloat32(0.5)).toBe(0.5 + 2 ** -24);
		expect(nextFloat32(0.25)).toBeGreaterThan(0.25);
	});
});
