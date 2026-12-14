import { defineGroup, libraryGroup, types } from "$core";

const stdOklchGamutMap = libraryGroup("std-oklch-gamut-map@9432a5c147c78878");
export const stdColor = defineGroup(
	{
		id: "std-color",
		label: "Color",
		category: "color",
		aliases: [
			"RGB",
			"RGBA",
			"Combine Color",
			"Combine RGB",
			"Combine HSV",
			"Color Constant",
			"Solid Color",
			"OKLch",
		],
		widget: {
			kind: "color",
			mode: "mode",
			modes: {
				"0": { space: "rgb", components: ["red", "green", "blue"] },
				"1": { space: "hsv", components: ["hue", "saturation", "value"] },
				"2": { space: "oklch", components: ["lightness", "chroma", "oklch_hue"] },
			},
		},
	},
	(g) => {
		const mode = g.enumInput("mode", {
			label: "Mode",
			variants: [
				{ value: 0, label: "RGB" },
				{ value: 1, label: "HSV" },
				{ value: 2, label: "OKLch" },
			],
			initial: 1,
		});
		const red = g.input("red", {
			label: "Red",
			default: 0.8,
			type: types.f32,
			owner: { input: mode, value: 0 },
		});
		const green = g.input("green", {
			label: "Green",
			default: 0.8,
			type: types.f32,
			owner: { input: mode, value: 0 },
		});
		const blue = g.input("blue", {
			label: "Blue",
			default: 0.8,
			type: types.f32,
			owner: { input: mode, value: 0 },
		});
		const hue = g.input("hue", {
			label: "Hue",
			default: 0,
			type: types.f32,
			min: 0,
			max: 1,
			owner: { input: mode, value: 1 },
		});
		const saturation = g.input("saturation", {
			label: "Saturation",
			default: 0,
			type: types.f32,
			min: 0,
			max: 1,
			owner: { input: mode, value: 1 },
		});
		const value = g.input("value", {
			label: "Value",
			default: 0.9063,
			type: types.f32,
			min: 0,
			max: 1,
			owner: { input: mode, value: 1 },
		});
		const lightness = g.input("lightness", {
			label: "Lightness",
			default: 0.9283,
			type: types.f32,
			min: 0,
			max: 1,
			owner: { input: mode, value: 2 },
		});
		const chroma = g.input("chroma", {
			label: "Chroma",
			default: 0,
			type: types.f32,
			min: 0,
			max: 1,
			owner: { input: mode, value: 2 },
		});
		const oklchHue = g.input("oklch_hue", {
			label: "Hue",
			default: 0,
			type: types.f32,
			min: 0,
			max: 360,
			owner: { input: mode, value: 2 },
		});
		const alpha = g.input("alpha", {
			label: "Alpha",
			default: 1,
			type: types.f32,
			min: 0,
			max: 1,
		});
		let value2;
		g.frame({ label: "RGB", note: "Red, green and blue, as given." }, () => {
			value2 = g.vec(types.vec3f, [red, green, blue]);
		});
		let result;
		g.frame({ label: "HSV" }, () => {
			let result2;
			g.frame(
				{
					label: "To sRGB",
					note: "Each channel's distance around the hue circle,\nmixed in by saturation and scaled by value.",
				},
				() => {
					const value3 = g.vec(types.vec3f, [1, 0.6666666666666666, 0.3333333333333333]);
					const add = g.op("add", hue, value3);
					const fract = g.op("fract", add);
					const mul = g.op("mul", fract, 6);
					const sub = g.op("sub", mul, 3);
					const abs = g.op("abs", sub);
					const sub2 = g.op("sub", abs, 1);
					const clamp = g.op("clamp", sub2, 0, 1);
					const mix = g.op("mix", 1, clamp, saturation);
					const mul2 = g.op("mul", mix, value);
					result2 = g.op("max", mul2, 0);
				},
			);
			g.frame(
				{
					label: "To linear",
					note: "sRGB's transfer function undone: HSV picks display colours.",
				},
				() => {
					const add2 = g.op("add", result2, 0.055);
					const div = g.op("div", add2, 1.055);
					const pow = g.op("pow", div, 2.4);
					const div2 = g.op("div", result2, 12.92);
					const compare = g.node("compare", {
						operands: [result2, 0.04045],
						settings: { op: "<=" },
					});
					result = g.op("switch", compare, pow, div2);
				},
			);
		});
		let v6f273e49399f48a7967a5ef67e4d6b0b, out;
		g.frame(
			{
				label: "OKLch",
				note: "Lightness, chroma and hue (in degrees), mapped into the display's gamut.",
			},
			() => {
				const value4 = g.vec(types.vec3f, [lightness, chroma, oklchHue]);
				const call = g.call(stdOklchGamutMap, { oklch: value4 });
				v6f273e49399f48a7967a5ef67e4d6b0b = call["rgb"];
			},
		);
		const match = g.match(mode, { 0: value2, 1: result, 2: v6f273e49399f48a7967a5ef67e4d6b0b });
		g.output("color", match, { type: types.vec3f, label: "Color" });
		g.frame({ label: "Alpha" }, () => {
			const separateVector = g.op("separate-vector", match);
			const y = g.out(separateVector, "y");
			const z = g.out(separateVector, "z");
			const value5 = g.vec(types.vec4f, [separateVector, y, z, alpha]);
			g.output("rgba", value5, { type: types.vec4f, label: "RGBA" });
		});
	},
);
