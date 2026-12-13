import { describe, expect, test } from "bun:test";

import { initCore } from "../wasm/init";
import { GraphModel } from "../wasm/model";
import { defaultScene } from "../wasm/static";
import { defineGroup, type GroupBuilder, GroupDefinitionError, groupsFile, types } from "./index";

await initCore();

const componentSum = defineGroup(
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

const repeatCount = defineGroup(
	{ id: "my-repeat-count", label: "Repeat Count", category: "vector" },
	(g) => {
		const count = g.input("count", { type: types.f32, label: "Count" });
		const zone = g.repeat(count, (body) => {
			const total = body.item({ label: "total", type: types.f32, initial: 0 });
			body.set("total", g.op("add", total, 1));
		});
		g.output("total", zone.get("total"), { type: types.f32, label: "Total" });
	},
);

const framedSine = defineGroup(
	{ id: "my-framed-sine", label: "Framed Sine", category: "vector" },
	(g) => {
		const x = g.input("x", { type: types.f32, label: "X", default: 0.5 });
		const y = g.frame({ label: "Wave", note: "A sine of x" }, () => g.op("sin", x));
		g.output("y", y, { type: types.f32, label: "Y" });
	},
);

function addInstance(model: GraphModel, ref: string): string {
	return model.apply({
		kind: "addMenuEntry",
		args: { entry: { key: `group:${ref}` }, position: { x: 0, y: 0 } },
	}) as string;
}

describe("groups defined in TypeScript", () => {
	test("each defines an entry under a versioned ref, with the label it was given", () => {
		for (const [definition, id, label] of [
			[componentSum, "my-component-sum", "Component Sum"],
			[repeatCount, "my-repeat-count", "Repeat Count"],
			[framedSine, "my-framed-sine", "Framed Sine"],
		] as const) {
			expect(definition.entry.id.startsWith(`${id}@`)).toBe(true);
			expect(definition.entry.label).toBe(label);
			expect(definition.entry.category).toBe("vector");
			expect(definition.diagnostics).toEqual([]);
		}
	});

	test("the groups import into a project, and an instance of each renders", () => {
		const model = new GraphModel(structuredClone(defaultScene));
		const imported = model.apply({
			kind: "importGroups",
			args: { files: [groupsFile([componentSum, repeatCount, framedSine])] },
		}) as { ok: boolean; value: { imported: number } };
		expect(imported.ok).toBe(true);
		expect(imported.value.imported).toBe(3);

		for (const definition of [componentSum, repeatCount, framedSine]) {
			const node = addInstance(model, definition.entry.id);
			expect(model.resolveNode(node)?.group?.definitionRef).toBe(definition.entry.id);
		}

		const plan = model.renderPlan();
		expect(plan).toBeDefined();
	});

	test("a wrong socket type is an error naming the output call that links it", () => {
		let caught: unknown;
		try {
			defineGroup({ id: "wrong-socket", label: "Wrong Socket", category: "vector" }, (g) => {
				const vector = g.input("vector", { type: types.vec3f });
				g.output("out", vector, { type: types.f32 });
			});
		} catch (error) {
			caught = error;
		}
		expect(caught).toBeInstanceOf(GroupDefinitionError);
		const error = caught as GroupDefinitionError;
		expect(error.errors[0]?.call?.method).toBe("output");
		expect(error.errors[0]?.call?.index).toBe(1);
	});

	test("an op's name and operands are typed from the node registry", () => {
		// Type-checked only: the mistakes it marks would throw if it ran.
		const typed = (g: GroupBuilder): void => {
			const x = g.input("x", { type: types.f32 });
			// @ts-expect-error -- not a node type
			g.op("no-such-node", x);
			// @ts-expect-error -- dot takes two operands
			g.op("dot", x);
			g.output("y", g.op("sin", x), { type: types.f32 });
		};
		expect(typeof typed).toBe("function");
	});
});
