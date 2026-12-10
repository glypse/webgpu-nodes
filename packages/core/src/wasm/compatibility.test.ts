import { describe, expect, it } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

import * as v from "valibot";

import { CompatibilityFixtureSchema } from "./format";
import { initCore } from "./init";
import { GraphModel } from "./model";
import type { GraphProject } from "./wire";

const DIR = join(import.meta.dir, "../../../../fixtures/compatibility");

await initCore();

const names = readdirSync(DIR, { withFileTypes: true })
	.filter((entry) => entry.isDirectory())
	.map((entry) => entry.name)
	.sort();

describe("compatibility fixtures through the WASM facade", () => {
	it("has fixtures", () => {
		expect(names.length).toBeGreaterThanOrEqual(4);
	});

	for (const name of names) {
		it(name, () => {
			const dir = join(DIR, name);
			const project = JSON.parse(
				readFileSync(join(dir, "project.json"), "utf8"),
			) as GraphProject;
			const json: unknown = JSON.parse(readFileSync(join(dir, "expect.json"), "utf8"));
			const parsed = v.safeParse(CompatibilityFixtureSchema, json);
			if (!parsed.success) {
				throw new Error(
					`${name} is not a compatibility fixture: ${JSON.stringify(v.flatten(parsed.issues))}`,
				);
			}

			const model = new GraphModel(project);
			const report = model.compatibility();
			model.dispose();

			expect(report).toEqual(parsed.output.incompatibilities);
		});
	}
});
