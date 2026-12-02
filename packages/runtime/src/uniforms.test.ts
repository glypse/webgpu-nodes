import { describe, expect, it } from "bun:test";

import type { UniformBlock } from "$core";

import { packBlock } from "./uniforms";

const frame: UniformBlock = {
	binding: 0,
	size: 32,
	fields: {
		time: { offset: 0, scalar: "f32", components: 1 },
		delta: { offset: 4, scalar: "f32", components: 1 },
		resolution: { offset: 8, scalar: "f32", components: 2 },
		frame: { offset: 16, scalar: "u32", components: 1 },
	},
};

const uniforms: UniformBlock = {
	binding: 1,
	size: 16,
	fields: {
		a: { offset: 0, scalar: "f32", components: 3 },
		b: { offset: 12, scalar: "f32", components: 1 },
	},
};

describe("packBlock", () => {
	it("writes each field at its offset, u32 fields as integers", () => {
		const buffer = packBlock(frame, {
			time: 1.5,
			delta: 0.25,
			resolution: [640, 360],
			frame: 7,
		});
		expect([...new Float32Array(buffer, 0, 4)]).toEqual([1.5, 0.25, 640, 360]);
		expect(new Uint32Array(buffer)[4]).toBe(7);
	});

	it("pads vectors and leaves missing values untouched", () => {
		const buffer = new ArrayBuffer(uniforms.size);
		new Float32Array(buffer).fill(9);
		packBlock(uniforms, { a: [1, 2, 3] }, buffer);
		// b packs into the vec3's fourth slot.
		expect(uniforms.fields.b?.offset).toBe(12);
		expect([...new Float32Array(buffer)]).toEqual([1, 2, 3, 9]);
	});
});
