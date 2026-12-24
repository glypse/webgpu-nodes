import { describe, expect, it } from "bun:test";

import { GraphModel } from "./model";

function add(model: GraphModel, nodeType: string): string {
	return model.apply({
		kind: "addNode",
		args: { nodeType, position: { x: 0, y: 0 } },
	}) as string;
}

function connect(model: GraphModel, source: string, target: string) {
	model.apply({
		kind: "connect",
		args: {
			connection: {
				source,
				sourceHandle: "out",
				target,
				targetHandle: "a",
			},
		},
	});
}

describe("loading over an open project", () => {
	it("reports a link of the loaded project as removed when it's deleted", () => {
		// A project saved elsewhere, with its own ids.
		const saved = new GraphModel();
		connect(saved, add(saved, "add"), add(saved, "mul"));
		const file = saved.getProjectJson();

		const open = new GraphModel(undefined, { sequentialIds: true });
		connect(open, add(open, "add"), add(open, "mul"));
		expect(open.replaceProject(file).ok).toBe(true);

		const [link] = open.root.edges;
		if (!link) throw new Error("the loaded project has no link");
		open.apply({ kind: "deleteNodes", args: { nodeIds: [], edgeIds: [link.id] } });
		expect(open.root.edges.map((edge) => edge.id)).not.toContain(link.id);

		open.dispose();
		saved.dispose();
	});
});

describe("replacing the project from saved text", () => {
	it("keeps the open project when the text doesn't load, and names the error", () => {
		const open = new GraphModel(undefined, { sequentialIds: true });
		add(open, "add");
		const before = open.getProjectJson();

		const notJson = open.replaceProject("{");
		expect(notJson.ok ? undefined : notJson.error.kind).toBe("invalid-json");
		const notProject = open.replaceProject("{}");
		expect(notProject.ok ? undefined : notProject.error.kind).toBe("invalid-schema");
		expect(open.getProjectJson()).toBe(before);

		open.dispose();
	});

	it("returns the project it loaded, read once", () => {
		const saved = new GraphModel();
		add(saved, "mul");
		const file = saved.getProjectJson();

		const open = new GraphModel(undefined, { sequentialIds: true });
		const loaded = open.replaceProject(file);
		if (!loaded.ok) throw new Error("the saved project doesn't load");
		const savedJson = JSON.parse(file) as { definitions: Record<string, unknown> };
		expect(Object.keys(loaded.value.definitions)).toEqual(Object.keys(savedJson.definitions));

		open.dispose();
		saved.dispose();
	});
});
