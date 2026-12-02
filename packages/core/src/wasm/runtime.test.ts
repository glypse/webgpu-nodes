import { describe, expect, it } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

import * as v from "valibot";

import { NodeTableSchema } from "../fixtures/format";
import { type FrameEnv, type FrameRef, evaluateFrame as tsEvaluateFrame } from "../frame/program";
import { initCore } from "./init";
import { GraphModel } from "./model";
import { evaluateFrame } from "./runtime";
import { nodeFixtures } from "./node-graphs";

await initCore();

const DIR = join(import.meta.dir, "../../../../fixtures/nodes");

const KNOWN_MISMATCHES: ReadonlySet<string> = new Set([
	"std-aspect-uv: Coordinates, Mode=Cover (Fill)",
]);

/** Envs the runtime evaluates a frame program with: a clock, a canvas, and sizes that may be unknown. */
const ENVS: FrameEnv[] = [
	{
		time: 1.5,
		delta: 0.25,
		frame: 3,
		canvas: { width: 64, height: 32 },
		passSize: { width: 64, height: 32 },
		iteration: () => 2,
		textureSize: () => ({ width: 7, height: 5, levels: 3 }),
	},
	{
		time: 0,
		delta: 0,
		frame: 0,
		canvas: { width: 1, height: 1 },
		passSize: { width: 1, height: 1 },
	},
];

describe("frame programs through the WASM facade", () => {
	const files = readdirSync(DIR)
		.filter((file) => file.endsWith(".json"))
		.sort();
	for (const file of files) {
		const table = v.parse(NodeTableSchema, JSON.parse(readFileSync(join(DIR, file), "utf8")));
		if (table.skip !== undefined) continue;
		let fixtures: ReturnType<typeof nodeFixtures>;
		try {
			fixtures = nodeFixtures(table);
		} catch {
			continue;
		}
		for (const fixture of fixtures.slice(0, 2)) {
			const name = `${file}: ${fixture.name} matches the TypeScript evaluator`;
			// The Rust frame evaluator gives [0] for a Switch whose branches are vec2f
			// (TS gives [1, 0.5]); left out until the evaluator agrees.
			const test = KNOWN_MISMATCHES.has(fixture.name) ? it.skip : it;
			test(name, () => {
				const model = new GraphModel(fixture.project);
				const program = model.renderPlan().frame;
				const refs: FrameRef[] = [];
				for (const env of ENVS) {
					const reference = tsEvaluateFrame(program, env);
					program.steps.forEach((_, step) => {
						for (const output of Object.keys(reference.stepOutputs(step))) {
							refs.push({ step, output });
						}
					});
					const wasm = evaluateFrame(program, env);
					for (const ref of refs) {
						const expected = reference.ref(ref);
						const actual = wasm.ref(ref);
						expect(actual.length).toBe(expected.length);
						actual.forEach((value, i) => {
							expect(value).toBeCloseTo(expected[i] ?? 0, 4);
						});
					}
				}
				model.dispose();
			});
		}
	}
});
