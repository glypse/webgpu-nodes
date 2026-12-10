import { type Backend, Renderer as PlayerRenderer } from "$player";

import { wasmFrameValues } from "./wasm-frame-values";

/** The player's renderer, evaluating frame programs in the core's WASM. */
export class Renderer extends PlayerRenderer {
	constructor(backend: Backend) {
		super(backend, wasmFrameValues);
	}
}
