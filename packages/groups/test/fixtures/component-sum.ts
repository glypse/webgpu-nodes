import { defineGroup, types } from "@webgpu-nodes/groups";

// The plan's Component Sum example: the sum of a vector's components, or of a scalar.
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
