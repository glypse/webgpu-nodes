import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import { freeFrameProgram, GraphModel, type GraphProject, type RenderPlan } from "./index";

type PlayerExports = {
	memory: WebAssembly.Memory;
	alloc(len: number): number;
	dealloc(pointer: number, len: number): void;
	load(pointer: number, len: number): number;
	input_length(): number;
	slot_width(): number;
	set_refs(pointer: number, count: number): number;
	ref_count(): number;
	evaluate(inputs: number, inputsLen: number, out: number, outLen: number): number;
};

type FrameRef = { step: number; output: string; component?: number };
type Layout = { inputs: number; loops: string[]; textures: string[] };

const PLAYER_WASM = join(import.meta.dir, "../player-wasm/player-core.wasm");
const FIXTURES = join(import.meta.dir, "../../../fixtures");

/** Every reference in a plan's resources, passes and uniforms that the top level computes. */
function topLevelRefs(plan: RenderPlan): FrameRef[] {
	const found = new Map<string, FrameRef>();
	const visit = (value: unknown) => {
		if (Array.isArray(value)) value.forEach(visit);
		else if (value && typeof value === "object") {
			const record = value as Record<string, unknown>;
			if (typeof record.step === "number" && typeof record.output === "string") {
				found.set(JSON.stringify(record), record as FrameRef);
			} else Object.values(record).forEach(visit);
		}
	};
	const { resources, passes, uniforms } = plan as Omit<RenderPlan, "frame">;
	visit(resources);
	visit(passes);
	visit(uniforms);
	return [...found.values()].filter((ref) => {
		try {
			plan.frame.locate(JSON.stringify([ref]));
			return true;
		} catch {
			return false;
		}
	});
}

/** Inputs of the layout with fixed values, so both evaluators see the same frame. */
function inputsFor(layout: Layout, frame: number): Float32Array {
	const inputs = new Float32Array(layout.inputs);
	inputs.set([0.5, 1 / 60, frame, 640, 480, 640, 480]);
	const loops = 7 + layout.loops.length;
	inputs.fill(Number.NaN, 7, loops);
	for (let i = 0; i < layout.textures.length; i++) inputs.set([256, 256, 9], loops + 3 * i);
	for (let i = loops + 3 * layout.textures.length; i < layout.inputs; i++) {
		inputs[i] = 0.5 + 0.125 * i;
	}
	return inputs;
}

async function instantiate(): Promise<PlayerExports> {
	const { instance } = await WebAssembly.instantiate(readFileSync(PLAYER_WASM));
	return instance.exports as unknown as PlayerExports;
}

/** A project's references and inputs, evaluated by the core WASM and by the player WASM. */
async function setUp(path: string) {
	const project = JSON.parse(readFileSync(join(FIXTURES, path), "utf8")) as GraphProject;
	const model = new GraphModel(project);
	const plan = model.renderPlan();
	const refs = topLevelRefs(plan);
	const layout = JSON.parse(plan.frame.layout()) as Layout;
	const core = plan.frame.evaluator();
	const slots = Uint32Array.from(refs, (ref) => core.add(JSON.stringify(ref)));
	const player = await instantiate();

	const bytes = new Uint8Array(plan.frame.binary());
	const programAt = player.alloc(bytes.length);
	new Uint8Array(player.memory.buffer, programAt, bytes.length).set(bytes);
	expect(player.load(programAt, bytes.length)).toBe(0);
	player.dealloc(programAt, bytes.length);
	expect(player.input_length()).toBe(layout.inputs);
	expect(player.slot_width()).toBe(core.slotWidth);

	const triples = new Uint32Array(plan.frame.locate(JSON.stringify(refs)));
	const refsAt = player.alloc(triples.byteLength);
	new Uint32Array(player.memory.buffer, refsAt, triples.length).set(triples);
	expect(player.set_refs(refsAt, refs.length)).toBe(0);
	player.dealloc(refsAt, triples.byteLength);

	return {
		plan,
		model,
		refs,
		layout,
		core,
		slots,
		player,
		width: core.slotWidth,
		dispose() {
			freeFrameProgram(plan.frame);
			model.dispose();
		},
	};
}

describe("player-core WASM", () => {
	for (const path of ["perf/demo.json", "frame-graph-maths/project.json"]) {
		test(`evaluates ${path} as the core WASM does`, async () => {
			const set = await setUp(path);
			try {
				expect(set.refs.length).toBeGreaterThan(0);
				expect(set.player.ref_count()).toBe(set.refs.length);
				const { player, width } = set;
				const outLen = set.refs.length * width;
				for (const frame of [1, 2]) {
					const inputs = inputsFor(set.layout, frame);
					const expected = new Float32Array(outLen);
					set.core.evaluate(inputs, set.slots, expected);

					const inAt = player.alloc(inputs.byteLength);
					const outAt = player.alloc(outLen * 4);
					new Float32Array(player.memory.buffer, inAt, inputs.length).set(inputs);
					expect(player.evaluate(inAt, inputs.length, outAt, outLen)).toBe(0);
					const got = new Float32Array(player.memory.buffer, outAt, outLen).slice();
					player.dealloc(inAt, inputs.byteLength);
					player.dealloc(outAt, outLen * 4);

					for (let i = 0; i < outLen; i++) {
						if (!Object.is(got[i], expected[i])) {
							throw new Error(
								`frame ${String(frame)}, float ${String(i)}: player ${String(got[i])}, core ${String(expected[i])}`,
							);
						}
					}
				}
			} finally {
				set.dispose();
			}
		});
	}
});

/**
 * Per-frame time of evaluating every top-level reference, on both WASM evaluators.
 * Each frame writes its inputs first, as an exported component does. Opt in with
 * `PLAYER_BENCH=1 bun test src/player-core.test.ts`; the figures go in docs/plans/perf-baselines.md.
 */
(process.env.PLAYER_BENCH === "1" ? describe : describe.skip)("frame evaluation time", () => {
	const FRAMES = 20_000;
	for (const path of ["perf/demo.json", "perf/large.json"]) {
		test(path, async () => {
			const set = await setUp(path);
			try {
				const { player, width } = set;
				const outLen = set.refs.length * width;
				const inAt = player.alloc(set.layout.inputs * 4);
				const outAt = player.alloc(outLen * 4);
				const inputs = inputsFor(set.layout, 0);
				const core = set.core;
				const coreOut = new Float32Array(outLen);
				const coreMs = timeFrames(FRAMES, (frame) => {
					inputs[2] = frame;
					core.evaluate(inputs, set.slots, coreOut);
				});
				const playerMs = timeFrames(FRAMES, (frame) => {
					inputs[2] = frame;
					new Float32Array(player.memory.buffer, inAt, inputs.length).set(inputs);
					player.evaluate(inAt, inputs.length, outAt, outLen);
				});
				player.dealloc(inAt, set.layout.inputs * 4);
				player.dealloc(outAt, outLen * 4);
				console.log(
					`${path}: ${String(set.refs.length)} references; core ${((coreMs * 1000) / FRAMES).toFixed(2)} us, player ${((playerMs * 1000) / FRAMES).toFixed(2)} us per frame`,
				);
			} finally {
				set.dispose();
			}
		});
	}
});

/** Milliseconds for `frames` calls of `frame`, after a warm-up of the same length over 1/10th. */
function timeFrames(frames: number, frame: (index: number) => void): number {
	for (let i = 0; i < frames / 10; i++) frame(i);
	const start = performance.now();
	for (let i = 0; i < frames; i++) frame(i);
	return performance.now() - start;
}
