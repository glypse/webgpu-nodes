import type { BlockBuffer, BlockStore } from "../backend";
import { regionCapacity } from "../blocks";
import { created } from "./context";

/**
 * A block buffer of WebGL 2: the one an encode's draws bind ranges of. Its size
 * is the one the last upload made it, which the encode's own upload may change.
 */
export class GlBlockBuffer implements BlockBuffer {
	size = 0;

	constructor(readonly buffer: WebGLBuffer) {}

	/** Nothing to keep: the buffer is only freed with the store, and encodes run in submission order. */
	release() {
		// The buffer is freed with the store, not with the encodes that wrote it.
	}
}

/**
 * The block buffer of a compiled plan. WebGL 2 runs an encode's commands when it's
 * submitted, so the buffer is only ever written just before those, by `writeBlocks`.
 */
export class GlBlockStore implements BlockStore {
	private readonly blocks: GlBlockBuffer;

	constructor(private readonly gl: WebGL2RenderingContext) {
		this.blocks = new GlBlockBuffer(created(gl.createBuffer(), "a WebGL buffer"));
	}

	reserve(): BlockBuffer {
		return this.blocks;
	}

	destroy() {
		this.gl.deleteBuffer(this.blocks.buffer);
	}
}

/** Writes `bytes` at the start of `blocks`, making the buffer the size the region needs. */
export function writeBlocks(gl: WebGL2RenderingContext, blocks: GlBlockBuffer, bytes: Uint8Array) {
	gl.bindBuffer(gl.UNIFORM_BUFFER, blocks.buffer);
	const capacity = regionCapacity(blocks.size, bytes.byteLength);
	if (capacity !== blocks.size) {
		gl.bufferData(gl.UNIFORM_BUFFER, capacity, gl.DYNAMIC_DRAW);
		blocks.size = capacity;
	}
	gl.bufferSubData(gl.UNIFORM_BUFFER, 0, bytes);
}
