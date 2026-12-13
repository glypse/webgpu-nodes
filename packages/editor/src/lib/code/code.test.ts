import { describe, expect, test } from "bun:test";

import { strip as stripOutcome, type Stripped } from "$core/code-tools";

import { createCheckerWorker } from "./checker";
import { GROUPS_TYPES, LIB_FILES } from "./checker-sources.generated";
import { SCRIPT_PATH } from "./protocol";
import { runScript } from "./runner";
import { sourceLines } from "./sourcemap";

const COMPONENT_SUM = `import { defineGroup, types } from "@webgpu-nodes/groups";

export default defineGroup(
	{ id: "my-component-sum", label: "Component Sum", category: "vector" },
	(g) => {
		const t = g.typeVariable("t", "T", [types.vec3f, types.f32]);
		const vector = g.input("vector", { type: t, label: "Vector" });
		const dot = g.op("dot", vector, 1);
		g.output("sum", g.widthSwitch(vector, [vector, dot, dot, dot]), {
			type: types.f32,
			label: "Sum",
		});
	},
);
`;

const sources = { libs: LIB_FILES, groups: GROUPS_TYPES };

/** The Oxc stripping of `source`, which must strip. */
async function strip(source: string): Promise<Stripped> {
	const result = await stripOutcome(source);
	if (!result.ok) throw new Error(result.error.message);
	return { code: result.code, map: result.map };
}

describe("strip", () => {
	test("removes the types and keeps the lines of the source", async () => {
		const source = "const a: number = 1;\nexport default a;\n";
		const { code, map } = await strip(source);
		expect(code).not.toContain(": number");
		expect(code.split("\n")[1]).toContain("export default a");
		expect(sourceLines(map)[1]).toBe(1);
	});
});

describe("sourceLines", () => {
	test("maps each generated line to the source line of its first segment", () => {
		// Two generated lines: the first maps to source line 0, the second to source line 2.
		expect(sourceLines('{"mappings":"AAAA;AAEA"}')).toEqual([0, 2]);
	});
});

describe("checker", () => {
	test("reports a type error with the library and the facade's types in place", async () => {
		const checker = createCheckerWorker(sources);
		await checker.initialize();
		checker.updateFile({
			path: SCRIPT_PATH,
			code: COMPONENT_SUM.replace('label: "Sum"', "label: 1"),
		});
		const problems = checker.getLints({ path: SCRIPT_PATH, diagnosticCodesToIgnore: [] });
		expect(problems.some((p) => p.severity === "error")).toBe(true);
	});

	test("a valid group checks clean", async () => {
		const checker = createCheckerWorker(sources);
		await checker.initialize();
		checker.updateFile({ path: SCRIPT_PATH, code: COMPONENT_SUM });
		expect(checker.getLints({ path: SCRIPT_PATH, diagnosticCodesToIgnore: [] })).toEqual([]);
	});

	test("completes members of the facade and gives hover text", async () => {
		const checker = createCheckerWorker(sources);
		await checker.initialize();
		checker.updateFile({ path: SCRIPT_PATH, code: COMPONENT_SUM });
		const at = COMPONENT_SUM.indexOf("g.input");
		const completions = await checker.getAutocompletion({
			path: SCRIPT_PATH,
			context: { pos: at + 2, explicit: true },
		});
		expect(completions?.options.map((o) => o.label)).toContain("input");
		const hover = checker.getHover({
			path: SCRIPT_PATH,
			pos: COMPONENT_SUM.indexOf("defineGroup"),
		});
		expect(hover?.quickInfo).toBeDefined();
	});
});

describe("the plan's example", () => {
	test("defines the Component Sum group", async () => {
		const example = `import { defineGroup, types } from "@webgpu-nodes/groups";

export default defineGroup(
	{ id: "my-component-sum", label: "Component Sum", category: "vector" },
	(g) => {
		const t = g.typeVariable("t", "T", [types.vec3f, types.f32]);
		const vector = g.input("vector", { type: t, label: "Vector" });
		const dot = g.op("dot", vector, 1);
		g.output("sum", g.widthSwitch(vector, [vector, dot, dot, dot]), {
			type: types.f32,
			label: "Sum",
		});
	},
);
`;
		const result = await runScript((await strip(example)).code);
		expect(result.ok).toBe(true);
		if (!result.ok) return;
		expect(result.groups[0]?.entry.label).toBe("Component Sum");
	});
});

describe("runScript", () => {
	test("runs a script and returns the group it defines", async () => {
		const result = await runScript((await strip(COMPONENT_SUM)).code);
		expect(result.ok).toBe(true);
		if (!result.ok) return;
		expect(result.groups.map((group) => group.id)).toEqual(["my-component-sum"]);
		expect(result.groups[0]?.entry.label).toBe("Component Sum");
	});

	test("a builder error names the line of the call it failed on", async () => {
		const broken = COMPONENT_SUM.replace(
			'const dot = g.op("dot", vector, 1);',
			'const dot = g.op("no-such-op", vector, 1);',
		);
		const result = await runScript((await strip(broken)).code);
		expect(result.ok).toBe(false);
		if (result.ok) return;
		const error = result.errors[0];
		expect(error?.line).toBeDefined();
		const stripped = await strip(broken);
		const sourceLine = sourceLines(stripped.map)[error?.line ?? -1];
		expect(broken.split("\n")[sourceLine ?? -1]).toContain("no-such-op");
	});
});
