import { describe, expect, it } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

import * as v from "valibot";

import { PropsFixtureSchema } from "./format";
import { initCore } from "./init";
import { GraphModel } from "./model";
import type { GraphProject } from "./wire";

const DIR = join(import.meta.dir, "../../../../fixtures/props");

await initCore();

const names = readdirSync(DIR, { withFileTypes: true })
	.filter((entry) => entry.isDirectory())
	.map((entry) => entry.name)
	.sort();

describe("props fixtures through the WASM facade", () => {
	it("has fixtures", () => {
		expect(names.length).toBeGreaterThanOrEqual(1);
	});

	for (const name of names) {
		it(name, () => {
			const dir = join(DIR, name);
			const project = JSON.parse(
				readFileSync(join(dir, "project.json"), "utf8"),
			) as GraphProject;
			const json: unknown = JSON.parse(readFileSync(join(dir, "expect.json"), "utf8"));
			const parsed = v.safeParse(PropsFixtureSchema, json);
			if (!parsed.success) {
				throw new Error(
					`${name} is not a props fixture: ${JSON.stringify(v.flatten(parsed.issues))}`,
				);
			}

			const model = new GraphModel(project);
			const schema = model.props();
			model.dispose();

			expect(schema.props).toEqual(parsed.output.props);
		});
	}
});
