import { describe, expect, it } from "bun:test";

import { GlBlockBuffer, writeBlocks } from "./blocks";

/** The buffer calls a WebGL 2 context would get, recorded. */
function recordingGl() {
	const calls: [string, number][] = [];
	const gl = {
		UNIFORM_BUFFER: 1,
		DYNAMIC_DRAW: 2,
		bindBuffer: () => undefined,
		bufferData: (_target: number, size: number) => calls.push(["bufferData", size]),
		bufferSubData: (_target: number, _at: number, bytes: ArrayBufferView) =>
			calls.push(["bufferSubData", bytes.byteLength]),
	};
	return { gl: gl as unknown as WebGL2RenderingContext, calls };
}

describe("writeBlocks", () => {
	it("sizes the buffer to the region it's given, so a draw's whole block is inside it", () => {
		const { gl, calls } = recordingGl();
		const blocks = new GlBlockBuffer({});
		writeBlocks(gl, blocks, new Uint8Array(256));
		expect(calls).toEqual([
			["bufferData", 256],
			["bufferSubData", 256],
		]);
		expect(blocks.size).toBe(256);
	});

	it("keeps a buffer that already fits, and only writes the region", () => {
		const { gl, calls } = recordingGl();
		const blocks = new GlBlockBuffer({});
		writeBlocks(gl, blocks, new Uint8Array(256));
		calls.length = 0;
		writeBlocks(gl, blocks, new Uint8Array(128));
		expect(calls).toEqual([["bufferSubData", 128]]);
	});
});
