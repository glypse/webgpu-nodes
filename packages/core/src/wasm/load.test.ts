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
