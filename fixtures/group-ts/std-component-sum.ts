import { defineGroup, types } from "$core";

export const stdComponentSum = defineGroup(
	{
		id: "std-component-sum",
		label: "Component Sum",
		category: "vector",
		aliases: ["Sum Components", "Add Components", "Horizontal Add", "Manhattan Length"],
		section: ["Helpers"],
		searchSection: "Helpers",
	},
	(g) => {
		const t = g.typeVariable("t", "T", [types.vec3f, types.vec2f, types.vec4f, types.f32]);
		const vector = g.input("vector", { label: "Vector", type: t });
		const dot = g.op("dot", vector, 1);
		const switch2 = g.widthSwitch(vector, [vector, dot, dot, dot]);
		g.output("sum", switch2, { type: types.f32, label: "Sum" });
	},
);
