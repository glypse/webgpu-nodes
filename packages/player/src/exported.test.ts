import { describe, expect, it } from "bun:test";

import type { FrameEnv, FrameRef } from "$core";

import {
	type EmittedFrame,
	type EmittedFrameInputs,
	emittedFrameValues,
	emittedInputs,
} from "./exported";

/** A module shaped as `frameProgramTypeScript` emits one: two values, one of them a vector. */
function emitted(calls: { count: number; last?: EmittedFrameInputs }): EmittedFrame {
	return {
		frameRefs: [
			{ step: 0, output: "value" },
			{ step: 1, output: "vector", component: 1 },
		],
		frameDependencies: [
			{ loops: ["loop"], textures: [] },
			{ loops: [], textures: ["texture"] },
		],
		frameValues(inputs) {
			calls.count += 1;
			calls.last = inputs;
			return [[inputs.time * 2], [inputs.canvas[0], inputs.canvas[1]]];
		},
	};
}

function env(overrides: Partial<FrameEnv> = {}): FrameEnv {
	return {
		time: 1.5,
		delta: 0.25,
		frame: 3,
		canvas: { width: 640, height: 360 },
		passSize: { width: 64, height: 32 },
		...overrides,
	};
}

const VALUE: FrameRef = { step: 0, output: "value" };
const SECOND: FrameRef = { step: 1, output: "vector", component: 1 };

describe("emittedFrameValues", () => {
	it("reads the values of references through the module's frameValues", () => {
		const calls = { count: 0 };
		const values = emittedFrameValues.evaluate(emitted(calls), env());
		expect(values.arg({ frame: VALUE })).toBe(3);
		expect(values.arg(7)).toBe(7);
		expect(values.component(SECOND, 1)).toBe(360);
		expect(values.component(SECOND, 5)).toBe(0);
	});

	it("evaluates the module once, on the first read", () => {
		const calls = { count: 0 };
		const values = emittedFrameValues.evaluate(emitted(calls), env());
		expect(calls.count).toBe(0);
		values.arg({ frame: VALUE });
		values.component(SECOND, 0);
		values.prepare([VALUE, SECOND]);
		expect(calls.count).toBe(1);
	});

	it("throws for a reference the module doesn't name", () => {
		const values = emittedFrameValues.evaluate(emitted({ count: 0 }), env());
		expect(() => values.arg({ frame: { step: 9, output: "missing" } })).toThrow(
			/no value for 9:missing/,
		);
	});

	it("unions the loops and textures of the references asked for", () => {
		const found = emittedFrameValues.dependencies(emitted({ count: 0 }), [VALUE, SECOND]);
		expect([...found.loops]).toEqual(["loop"]);
		expect([...found.textures]).toEqual(["texture"]);
		expect([
			...emittedFrameValues.dependencies(emitted({ count: 0 }), [VALUE]).textures,
		]).toEqual([]);
	});
});

describe("emittedInputs", () => {
	it("gives the frame's own values and the canvas and pass sizes", () => {
		const inputs = emittedInputs(env());
		expect(inputs).toMatchObject({
			time: 1.5,
			delta: 0.25,
			frame: 3,
			canvas: [640, 360],
			passSize: [64, 32],
		});
	});

	it("reads a loop's iteration as the environment gives it, undefined outside loops", () => {
		const inputs = emittedInputs(env({ iteration: (id) => (id === "loop" ? 4 : undefined) }));
		expect(inputs.iterations.loop).toBe(4);
		expect(inputs.iterations.other).toBeUndefined();
	});

	it("gives a texture's size as width, height and levels, NaN width when unknown", () => {
		const inputs = emittedInputs(
			env({
				textureSize: (id) =>
					id === "known" ? { width: 8, height: 4, levels: 3 } : undefined,
			}),
		);
		expect(inputs.textureSizes.known).toEqual([8, 4, 3]);
		expect(inputs.textureSizes.flat?.[0]).toBeNaN();
		expect(inputs.textureSizes.flat?.slice(1)).toEqual([0, 0]);
	});

	it("gives a scalar uniform as one component and leaves unknown names undefined", () => {
		const inputs = emittedInputs(env({ uniforms: { gain: 2, tint: [1, 0.5, 0.25] } }));
		expect(inputs.uniforms.gain).toEqual([2]);
		expect(inputs.uniforms.tint).toEqual([1, 0.5, 0.25]);
		expect(inputs.uniforms.none).toBeUndefined();
	});
});
