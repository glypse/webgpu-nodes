import { describe, expect, test } from "bun:test";

import { GraphModel } from "./model";

const AT = { x: 0, y: 0 };

function add(model: GraphModel, nodeType: string): string {
	return model.apply({ kind: "addNode", args: { nodeType, position: AT } }) as string;
}

describe("the mirror", () => {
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
