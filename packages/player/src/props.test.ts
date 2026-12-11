import { describe, expect, it } from "bun:test";

import type { Prop } from "$core";

import { attributeTextOf, isLive, propFromAttribute, uniformOf, uniformsOf } from "./props";

const gain: Prop = {
	name: "gain",
	attribute: "gain",
	label: "Gain",
	type: { kind: "value", ty: "f32" },
	default: 1.5,
	binding: { kind: "uniform", name: "u_gain", components: 1 },
};
const count: Prop = {
	name: "count",
	attribute: "count",
	label: "Count",
	type: { kind: "value", ty: "i32" },
	default: 2,
	binding: { kind: "uniform", name: "u_count", components: 1 },
};
const enabled: Prop = {
	name: "enabled",
	attribute: "enabled",
	label: "Enabled",
	type: { kind: "value", ty: "bool" },
	default: true,
	binding: { kind: "uniform", name: "u_enabled", components: 1 },
};
const tint: Prop = {
	name: "tint",
	label: "Tint",
	type: { kind: "colour", ty: "vec3f" },
	default: [1, 0.5, 0.25],
	binding: { kind: "uniform", name: "u_tint", components: 3 },
};
const mode: Prop = {
	name: "mode",
	label: "Mode",
	type: {
		kind: "enum",
		variants: [
			{ name: "Solid", value: 0 },
			{ name: "Stripes", value: 1 },
		],
	},
	default: "Stripes",
	binding: { kind: "compiled" },
};
const unused: Prop = {
	name: "time2",
	attribute: "time2",
	label: "Time",
	type: { kind: "value", ty: "f32" },
	default: 0,
	binding: { kind: "unused" },
};

describe("isLive", () => {
	it("is true for uniforms only", () => {
		expect([gain, tint, mode, unused].map(isLive)).toEqual([true, true, false, false]);
	});
});

describe("uniformOf", () => {
	it("writes a scalar as itself and a bool as 0 or 1", () => {
		expect(uniformOf(gain, 0.25)).toBe(0.25);
		expect(uniformOf(enabled, false)).toBe(0);
		expect(uniformOf(enabled, true)).toBe(1);
	});

	it("writes a vector as a tuple of its components", () => {
		expect(uniformOf(tint, [0, 1, 0])).toEqual([0, 1, 0]);
	});

	it("rejects a value of the wrong shape", () => {
		expect(() => uniformOf(tint, [1, 2])).toThrow(TypeError);
		expect(() => uniformOf(tint, 1)).toThrow(TypeError);
		expect(() => uniformOf(gain, [1, 2, 3])).toThrow(TypeError);
		expect(() => uniformOf(gain, "Solid")).toThrow(TypeError);
	});

	it("refuses a prop the shader compiles in", () => {
		expect(() => uniformOf(mode, 0)).toThrow(/compiled into the shader/);
	});
});

describe("propFromAttribute", () => {
	it("reads an f32 as written, an i32 truncated", () => {
		expect(propFromAttribute(gain, "0.75")).toBe(0.75);
		expect(propFromAttribute(count, "3.9")).toBe(3);
	});

	it("uses the default for a missing attribute, and rejects text that isn't a number", () => {
		expect(propFromAttribute(gain, null)).toBe(1.5);
		expect(propFromAttribute(gain, "")).toBeUndefined();
		expect(propFromAttribute(gain, "abc")).toBeUndefined();
		expect(propFromAttribute(gain, "Infinity")).toBeUndefined();
	});

	it("reads a bool as present, unless it says false", () => {
		expect(propFromAttribute(enabled, "")).toBe(true);
		expect(propFromAttribute(enabled, "false")).toBe(false);
		expect(propFromAttribute(enabled, null)).toBe(false);
	});

	it("gives nothing for a prop that isn't a scalar", () => {
		expect(propFromAttribute(tint, "1")).toBeUndefined();
		expect(propFromAttribute(mode, "Solid")).toBeUndefined();
	});
});

describe("attributeTextOf", () => {
	it("reflects numbers as text, a true bool as present and a false one as absent", () => {
		expect(attributeTextOf(0.5)).toBe("0.5");
		expect(attributeTextOf(true)).toBe("");
		expect(attributeTextOf(false)).toBeNull();
	});
});

describe("uniformsOf", () => {
	it("gives every uniform prop's value by its binding's name, defaults where unset", () => {
		const uniforms = uniformsOf([gain, tint, mode, unused], new Map([["tint", [0, 0, 1]]]));
		expect(uniforms).toEqual({ u_gain: 1.5, u_tint: [0, 0, 1] });
	});
});
