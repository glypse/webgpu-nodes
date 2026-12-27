import { afterEach, describe, expect, spyOn, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import type { ExportOptions } from "../generated/ExportOptions";
import { initCore } from "./init";
import { GraphModel } from "./model";
import { forgetLoadedModules } from "./modules";
import type { GraphProject } from "./wire";

await initCore();

const FIXTURES = join(import.meta.dir, "../../../../fixtures");
const text = (path: string) => readFileSync(join(FIXTURES, path), "utf8");
const recorded = (name: string): unknown => JSON.parse(text(`two-steps/${name}`));
const LAYOUT_PROJECT = { kind: "layoutProject", args: null } as const;

afterEach(() => {
	forgetLoadedModules();
});

function demo(): GraphModel {
	return new GraphModel(JSON.parse(text("perf/demo.json")) as GraphProject);
}

/** The positions of the nodes of `known`, by document and id, in the model's project now. */
function positionsOf(model: GraphModel, known: Record<string, Record<string, unknown>>) {
	const project = JSON.parse(model.getProjectJson()) as GraphProject;
	const out: Record<string, Record<string, [number, number]>> = {};
	for (const [key, ids] of Object.entries(known)) {
		const doc = project.definitions[key];
		out[key] = {};
		for (const node of doc?.nodes ?? []) {
			if (node.id in ids) (out[key] ??= {})[node.id] = [node.position.x, node.position.y];
		}
	}
	return out;
}

describe("the layout in its own module", () => {
	test("gives the positions the native layout recorded", async () => {
		const model = demo();
		const expected = recorded("demo-layout.json") as Record<
			string,
			Record<string, [number, number]>
		>;
		expect(await model.layout(LAYOUT_PROJECT)).toBe(true);
		expect(positionsOf(model, expected)).toEqual(expected);
	});

	test("gives the same positions where the browser has no base64 decoder", async () => {
		const decoder = Object.getOwnPropertyDescriptor(Uint8Array, "fromBase64");
		Object.defineProperty(Uint8Array, "fromBase64", { value: undefined, configurable: true });
		try {
			const model = demo();
			const expected = recorded("demo-layout.json") as Record<
				string,
				Record<string, [number, number]>
			>;
			expect(await model.layout(LAYOUT_PROJECT)).toBe(true);
			expect(positionsOf(model, expected)).toEqual(expected);
		} finally {
			if (decoder) Object.defineProperty(Uint8Array, "fromBase64", decoder);
		}
	});

	test("is one undo step", async () => {
		const model = demo();
		const before = model.getProjectJson();
		const steps = model.history.depths.undo;
		await model.layout(LAYOUT_PROJECT);
		expect(model.getProjectJson()).not.toBe(before);
		expect(model.history.depths.undo).toBe(steps + 1);
		model.apply({ kind: "undo" });
		expect(model.getProjectJson()).toBe(before);
	});

	test("is refused when applied without the engine's graphs", () => {
		expect(() => demo().apply(LAYOUT_PROJECT)).toThrow("no layout engine");
	});

	test("an edit while the module loads is laid out too", async () => {
		const model = demo();
		const far = { x: 100_000, y: 100_000 };
		const pending = model.layout(LAYOUT_PROJECT);
		// The module is loading: this lands before the layout is applied.
		const added = model.apply({
			kind: "addNode",
			args: { nodeType: "sin", position: far },
		}) as string;
		expect(await pending).toBe(true);
		const at = model.root.nodesById.get(added)?.position;
		expect(at?.x).toBeLessThan(far.x);
	});

	test("lays out the document open when asked, whatever is open when the module answers", async () => {
		const model = new GraphModel();
		const add = () =>
			model.apply({
				kind: "addNode",
				args: { nodeType: "sin", position: { x: 0, y: 0 } },
			}) as string;
		const [inside, outside] = [add(), add()];
		model.apply({ kind: "groupSelection", args: { selected: [inside] } });
		const group = model.root.nodes.find((node) => node.type === "node-group")?.id ?? "";
		const at = (id: string) => model.root.nodesById.get(id)?.position;
		const before = JSON.stringify([at(group), at(outside)]);
		const pending = model.layout({ kind: "layoutDocument", args: null });
		// The user opens the group while the module loads: neither content nor selection changes.
		model.apply({ kind: "enterGroup", args: { groupNodeId: group } });
		expect(await pending).toBe(true);
		expect(JSON.stringify([at(group), at(outside)])).not.toBe(before);
	});

	test("lays out the nodes selected when asked, whatever is selected when the module answers", async () => {
		const model = new GraphModel();
		const add = () =>
			model.apply({
				kind: "addNode",
				args: { nodeType: "sin", position: { x: 0, y: 0 } },
			}) as string;
		const [first, second, other] = [add(), add(), add()];
		model.apply({ kind: "selectNodes", args: { nodeIds: [first, second] } });
		const pending = model.layout({ kind: "layoutSelection", args: null });
		model.apply({ kind: "selectNodes", args: { nodeIds: [other] } });
		expect(await pending).toBe(true);
		const y = (id: string) => model.root.nodesById.get(id)?.position.y ?? 0;
		expect(y(first)).not.toBe(y(second));
		expect(y(other)).toBe(0);
	});

	test("a failed load is an error, and the next try loads again", async () => {
		const model = demo();
		const before = model.getProjectJson();
		const read = spyOn(Bun, "file").mockImplementationOnce(() => {
			throw new Error("offline");
		});
		await expect(model.layout(LAYOUT_PROJECT)).rejects.toThrow(
			"layout engine couldn't be loaded",
		);
		read.mockRestore();
		expect(model.getProjectJson()).toBe(before);
		expect(await model.layout(LAYOUT_PROJECT)).toBe(true);
	});
});

describe("the code printer in its own module", () => {
	const options = (
		language: "typescript" | "javascript",
		framework: "vue" | null,
	): ExportOptions => ({
		tag: "root-interface",
		renderers: ["webgpu", "webgl2"],
		language,
		mode: "npm",
		framework,
	});
	const root = () =>
		new GraphModel(JSON.parse(text("props/root-interface/project.json")) as GraphProject);

	test("prints what the native printer recorded", async () => {
		const expected = recorded("exports.json") as Record<string, Record<string, string>>;
		const model = root();
		for (const [name, language, framework] of [
			["typescript-vue", "typescript", "vue"],
			["javascript", "javascript", null],
		] as const) {
			const exported = await model.exportProject(options(language, framework));
			const texts: Record<string, string> = {};
			for (const file of exported.files) {
				if (typeof file.contents === "string") texts[file.path] = file.contents;
			}
			expect(texts).toEqual(expected[name] ?? {});
		}
	});

	test("is not needed to tell that an export is refused", () => {
		const model = root();
		expect(() =>
			model.exportUnprinted({ ...options("typescript", null), renderers: [] }),
		).toThrow("choose at least one renderer");
	});

	test("a failed load is an error, and the next try loads again", async () => {
		const model = root();
		const read = spyOn(Bun, "file").mockImplementationOnce(() => {
			throw new Error("offline");
		});
		await expect(model.exportProject(options("typescript", null))).rejects.toThrow(
			"code printer couldn't be loaded",
		);
		read.mockRestore();
		const exported = await model.exportProject(options("typescript", null));
		expect(exported.files.some((file) => file.path === "root-interface.ts")).toBe(true);
	});
});
