import { defineGroup, libraryGroup, types } from "$core";

const stdLuma = libraryGroup("std-luma@7324f8d002d751a3");
const stdLucasKanadeStep = libraryGroup("std-lucas-kanade-step@e8548f1e939a99ef");
export const stdOpticalFlow = defineGroup(
	{
		id: "std-optical-flow",
		label: "Optical Flow",
		category: "texture",
		aliases: [
			"Motion Estimation",
			"Motion Vectors",
			"Lucas Kanade",
			"Pyramidal Lucas Kanade",
			"Velocity",
		],
		section: ["Motion"],
	},
	(g) => {
		const current = g.input("current", { label: "Current", type: types.texture });
		const previous = g.input("previous", { label: "Previous", type: types.texture });
		const guess = g.input("guess", { label: "Guess", type: types.texture });
		const levels = g.input("levels", { label: "Levels", default: 6, type: types.i32, min: 1 });
		const iterations = g.input("iterations", {
			label: "Iterations",
			default: 1,
			type: types.i32,
			min: 0,
		});
		const window = g.input("window", { label: "Window", default: 5, type: types.f32, min: 0 });
		const damping = g.input("damping", {
			label: "Damping",
			default: 0.0005,
			type: types.f32,
			min: 0,
		});
		let v80972d614f5446d2A0df58cce7bd1baa, color, color2, d3c43c848cb04be0Ad24A9a590f6a53d;
		g.frame(
			{
				label: "Pyramids",
				note: "The logarithm of both frames' luma, each with its mip chain.",
			},
			() => {
				const uv = g.op("uv");
				const sampleTexture = g.op("sample-texture", current, uv, 0, 0, 0);
				const separateVector = g.op("separate-vector", sampleTexture);
				const y = g.out(separateVector, "y");
				const z = g.out(separateVector, "z");
				const value = g.vec(types.vec3f, [separateVector, y, z]);
				const { luma } = g.call(stdLuma, { rgb: value });
				const max = g.op("max", luma, 0);
				const add = g.op("add", max, 0.02);
				const log = g.op("log", add);
				const textures = g.renderTexture(
					[{ label: "luma", value: log, type: types.f32, format: "r16float" }],
					{ like: current, mips: true },
				);
				v80972d614f5446d2A0df58cce7bd1baa = textures["luma"];
				const uv2 = g.op("uv");
				const sampleTexture2 = g.op("sample-texture", previous, uv2, 0, 0, 0);
				const separateVector2 = g.op("separate-vector", sampleTexture2);
				const y2 = g.out(separateVector2, "y");
				const z2 = g.out(separateVector2, "z");
				const value2 = g.vec(types.vec3f, [separateVector2, y2, z2]);
				const { luma: luma2 } = g.call(stdLuma, { rgb: value2 });
				const max2 = g.op("max", luma2, 0);
				const add2 = g.op("add", max2, 0.02);
				const log2 = g.op("log", add2);
				const textures2 = g.renderTexture(
					[{ label: "luma", value: log2, type: types.f32, format: "r16float" }],
					{ like: previous, mips: true },
				);
				d3c43c848cb04be0Ad24A9a590f6a53d = textures2["luma"];
			},
		);
		const textureSize = g.op("texture-size", v80972d614f5446d2A0df58cce7bd1baa, 0);
		const levels2 = g.out(textureSize, "levels");
		const min = g.op("min", levels, levels2);
		const max3 = g.op("max", min, 1);
		const passes = g.passes(max3, (loop) => {
			const sub = g.op("sub", max3, 1);
			const sub2 = g.op("sub", sub, loop.iteration);
			const toFloat = g.op("to-float", sub2);
			const negate = g.op("negate", toFloat);
			const pow = g.op("pow", 2, negate);
			const flow = loop.item({
				label: "flow",
				type: types.texture,
				format: "rgba32float",
				size: { scale: pow, like: current },
				initial: guess,
			});
			const sub3 = g.op("sub", max3, 1);
			const sub4 = g.op("sub", sub3, loop.iteration);
			const toFloat2 = g.op("to-float", sub4);
			const negate2 = g.op("negate", toFloat2);
			const pow2 = g.op("pow", 2, negate2);
			const passes2 = g.passes(iterations, (loop2) => {
				const flow2 = loop2.item({
					label: "flow",
					type: types.texture,
					format: "rgba32float",
					size: { scale: pow2, like: current },
					initial: flow,
				});
				const { flow: flow3 } = g.call(stdLucasKanadeStep, {
					previous: d3c43c848cb04be0Ad24A9a590f6a53d,
					current: v80972d614f5446d2A0df58cce7bd1baa,
					flow: flow2,
					level: sub4,
					window: window,
					damping: damping,
				});
				loop2.set("flow", flow3);
			});
			const flow4 = passes2.get("flow");
			loop.set("flow", flow4);
		});
		const flow5 = passes.get("flow");
		g.output("flow", flow5, { label: "Flow" });
		const uv3 = g.op("uv");
		const sampleTexture3 = g.op("sample-texture", flow5, uv3, 0, 0, 0);
		const separateVector3 = g.op("separate-vector", sampleTexture3);
		const z3 = g.out(separateVector3, "z");
		g.output("confidence", z3, { label: "Confidence" });
	},
);
