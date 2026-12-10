import { describe, expect, test } from "bun:test";

import { initCore } from "./init";
import { GraphModel } from "./model";
import { defaultScene } from "./static";
import type { GraphProject } from "./wire";

await initCore();

const ASPECT_UV = "std-aspect-uv";

function addAspectUv(model: GraphModel): string {
	return model.apply({
		kind: "addMenuEntry",
		args: { entry: { key: `group:${ASPECT_UV}` }, position: { x: 0, y: 0 } },
	}) as string;
}

describe("standard-library groups", () => {
	test("an added library group enters with its definition's contents", () => {
		const model = new GraphModel(structuredClone(defaultScene));
		const rootNodes = model.root.nodes.length;
		const id = addAspectUv(model);
		const ref = model.resolveNode(id)?.group?.definitionRef ?? "";

		model.enterGroup(id);

		expect(model.activeDefinitionRef).toBe(ref);
		expect(model.activeDocument.nodes.length).toBeGreaterThan(0);
		expect(model.activeDocument.nodes.some((n) => n.type === "group-input")).toBe(true);
		expect(model.activeDocument.nodes.some((n) => n.type === "group-output")).toBe(true);
		expect(model.pathLabels.map((label) => label.label)).toContain("Aspect UV");
		expect(model.root.nodes.length).toBe(rootNodes + 1);
	});

	test("a saved project's library group enters with its definition's contents", () => {
		const model = new GraphModel(structuredClone(defaultScene));
		const id = addAspectUv(model);
		const ref = model.resolveNode(id)?.group?.definitionRef ?? "";
		const reloaded = new GraphModel(JSON.parse(model.getProjectJson()) as GraphProject);

		reloaded.enterGroup(id);

		expect(reloaded.activeDefinitionRef).toBe(ref);
		expect(reloaded.activeDocument.nodes.some((n) => n.type === "group-output")).toBe(true);
	});
});
