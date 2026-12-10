import type { ColorSpace } from "$core";

import type { Surface } from "../backend";

/** The canvas of a WebGL2 backend: its default framebuffer. */
export class GlSurface implements Surface {
	constructor(private readonly gl: WebGL2RenderingContext) {}

	configure(colorSpace: ColorSpace) {
		this.gl.drawingBufferColorSpace = colorSpace;
	}

	destroy() {
		// Nothing to release: the canvas belongs to whoever made it.
	}
}
