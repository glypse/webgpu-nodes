import { defineGroup, types } from "@webgpu-nodes/groups";

export default defineGroup({ id: "broken-op", label: "Broken", category: "vector" }, (g) => {
	const x = g.input("x", { type: types.f32, label: "X" });
	// @ts-expect-error -- not a node type: the builder reports it when the group is finished
	const y = g.op("no-such-op", x);
	g.output("y", y, { type: types.f32, label: "Y" });
});
