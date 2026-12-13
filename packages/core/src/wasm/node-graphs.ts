import * as v from "valibot";

import {
	type ExactNumber,
	ExactNumberSchema,
	type GpuFixture,
	GpuFixtureSchema,
	type NodeTable,
} from "./format";
import { core } from "./init";
import { COLOR_SPACES } from "./static";
import type { ColorSpace, GraphProject } from "./wire";

/** A case or sweep of a table as a project, the node under test being "subject". */
export type NodeFixture = {
	name: string;
	project: GraphProject;
	/** For cases: what `evaluate(model, "subject", output, colorSpace)` must give. */
	expect?: {
		output: string;
		values: ExactNumber[];
		tolerance?: { abs: number; rel: number };
		colorSpace: ColorSpace;
	};
	/** What a GPU runner draws and checks. */
	gpu: GpuFixture;
	/** The backends that draw this fixture but don't check it, each with why. */
	backends: { webgpu?: string; webgl2?: string };
};

const NodeFixtureSchema = v.object({
	name: v.string(),
	project: v.unknown(),
	expect: v.optional(
		v.object({
			output: v.string(),
			values: v.array(ExactNumberSchema),
			tolerance: v.optional(v.object({ abs: v.number(), rel: v.number() })),
			colorSpace: v.picklist(COLOR_SPACES),
		}),
	),
	gpu: GpuFixtureSchema,
	backends: v.object({ webgpu: v.optional(v.string()), webgl2: v.optional(v.string()) }),
});

/** A case or sweep of `table`, as fixtures: one per case, then one per sweep. The core expands them. */
export function nodeFixtures(table: NodeTable): NodeFixture[] {
	const fixtures = v.parse(
		v.array(NodeFixtureSchema),
		JSON.parse(core().nodeFixtures(JSON.stringify(table))),
	);
	return fixtures.map((fixture) => ({
		...fixture,
		project: fixture.project as GraphProject,
	}));
}
