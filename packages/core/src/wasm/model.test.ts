import { describe, expect, test } from "bun:test";

import { GraphModel } from "./model";
import { defaultScene } from "./static";

const AT = { x: 0, y: 0 };

function add(model: GraphModel, nodeType: string): string {
	return model.apply({ kind: "addNode", args: { nodeType, position: AT } }) as string;
}

describe("the mirror", () => {
	test("keeps its lookups equal to the document's after each kind of edit", () => {
		const model = new GraphModel();
		const check = () => {
			const doc = model.root;
			expect([...doc.nodesById.keys()].sort()).toEqual(doc.nodes.map((n) => n.id).sort());
			for (const node of doc.nodes) expect(doc.nodesById.get(node.id)).toBe(node);
			const ends = (key: "source" | "target") => {
				const lists = new Map<string, string[]>();
				for (const edge of doc.edges)
					lists.set(edge[key], [...(lists.get(edge[key]) ?? []), edge.id]);
				return lists;
			};
			const read = (map: Map<string, { id: string }[]>) =>
				new Map([...map].map(([key, edges]) => [key, edges.map((e) => e.id)]));
			expect(read(doc.edgesBySource)).toEqual(ends("source"));
			expect(read(doc.edgesByTarget)).toEqual(ends("target"));
		};
		const a = add(model, "sin");
		const b = add(model, "sin");
		const c = add(model, "sin");
		check();
		const link = (source: string, target: string) =>
			model.tryApply({
				kind: "connect",
				args: {
					connection: { source, sourceHandle: "result", target, targetHandle: "e" },
				},
			});
		link(a, b);
		check();
		link(b, c);
		check();
		link(a, c);
		// The link into c replaces the one from b.
		expect(model.root.edges.length).toBe(2);
		check();
		model.apply({ kind: "moveNodes", args: { from: { [a]: AT }, offset: { x: 3, y: 3 } } });
		check();
		model.apply({ kind: "deleteNodes", args: { nodeIds: [b] } });
		check();
		model.apply({ kind: "undo" });
		check();
		model.apply({ kind: "redo" });
		check();
		model.apply({ kind: "selectNodes", args: { nodeIds: [a, c] } });
		check();
		expect(model.root.nodesById.get(a)?.selected).toBe(true);
	});

	test("keeps a moved node's data", () => {
		const model = new GraphModel();
		const id = add(model, "sin");
		const before = model.root.nodesById.get(id);
		model.apply({ kind: "moveNodes", args: { from: { [id]: { x: 5, y: 5 } }, offset: AT } });
		const after = model.root.nodesById.get(id);
		expect(after?.position).toEqual({ x: 5, y: 5 });
		expect(after?.data).toBe(before?.data);
	});

	test("lists a group as prunable once its last node is gone", () => {
		const model = new GraphModel();
		const nodes = [add(model, "sin")];
		model.apply({ kind: "groupSelection", args: { selected: nodes } });
		const group = model.root.nodes.find((n) => n.type === "node-group")?.id ?? "";
		expect(model.getPrunableGroups()).toEqual([]);
		model.apply({ kind: "deleteNodes", args: { nodeIds: [group] } });
		expect(model.getPrunableGroups()).toHaveLength(1);
	});

	test("tells whether an Audio In reads the microphone", () => {
		const model = new GraphModel();
		const id = add(model, "audio-in");
		expect(model.usesMicrophone()).toBe(false);
		model.apply({
			kind: "setSetting",
			args: { nodeId: id, key: "source", value: "microphone" },
		});
		expect(model.usesMicrophone()).toBe(true);
	});
});

describe("the analysis revision", () => {
	test("stays through a plain number and moves with a setting", () => {
		const model = new GraphModel();
		const id = add(model, "audio-in");
		const declare = add(model, "declare");
		const before = model.analysisRevision;
		const content = model.contentRevision;
		model.apply({ kind: "setInputValue", args: { nodeId: declare, input: "x", value: 0.75 } });
		expect(model.contentRevision).toBeGreaterThan(content);
		expect(model.analysisRevision).toBe(before);
		model.apply({
			kind: "setSetting",
			args: { nodeId: id, key: "source", value: "microphone" },
		});
		expect(model.analysisRevision).toBeGreaterThan(before);
	});
});

describe("standard-library documents", () => {
	const ASPECT_UV = "std-aspect-uv";

	function addAspectUv(model: GraphModel): string {
		return model.apply({
			kind: "addMenuEntry",
			args: { entry: { key: `group:${ASPECT_UV}` }, position: AT },
		}) as string;
	}

	function refOf(model: GraphModel): string {
		const entry = model.library.find((e) => e.id === ASPECT_UV);
		if (!entry) throw new Error(`no library entry "${ASPECT_UV}"`);
		return entry.ref;
	}

	test("a new model holds no library document until one is read", () => {
		const model = new GraphModel(structuredClone(defaultScene));
		const held = model.project.definitions.size;
		expect(held).toBe(Object.keys(defaultScene.definitions).length);

		const doc = model.definition(refOf(model));

		expect(doc?.label).toBe("Aspect UV");
		expect(model.project.definitions.size).toBe(held + 1);
	});

	test("an edit to a copy stays in the model that made it, and undo restores it", () => {
		const model = new GraphModel();
		const other = new GraphModel();
		const id = addAspectUv(model);
		model.apply({ kind: "deepClone", args: { nodeId: id } });
		model.enterGroup(id);
		const before = model.activeDocument.nodes.length;

		add(model, "sin");
		expect(model.activeDocument.nodes.length).toBe(before + 1);
		model.undo();
		expect(model.activeDocument.nodes.length).toBe(before);

		const otherId = addAspectUv(other);
		other.enterGroup(otherId);
		expect(other.activeDocument.nodes.length).toBe(before);
		expect(other.activeDefinitionRef).toBe(refOf(other));
	});

	test("replacing the project starts its library documents unread again", () => {
		const model = new GraphModel();
		addAspectUv(model);
		const saved = model.getProjectJson();
		const reloaded = new GraphModel();

		expect(reloaded.replaceProject(saved).ok).toBe(true);

		expect(reloaded.project.definitions.has(refOf(reloaded))).toBe(false);
		expect(reloaded.definition(refOf(reloaded))?.label).toBe("Aspect UV");
	});

	test("replacing the project keeps the measured size of a node that stays", () => {
		const model = new GraphModel();
		const id = add(model, "sin");
		const saved = model.getProjectJson();
		const measured = { width: 120, height: 80 };
		model.root.nodes = model.root.nodes.map((n) => (n.id === id ? { ...n, measured } : n));

		expect(model.replaceProject(saved).ok).toBe(true);

		expect(model.root.nodesById.get(id)?.measured).toEqual(measured);
	});
});
