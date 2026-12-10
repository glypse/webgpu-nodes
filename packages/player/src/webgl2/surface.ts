import type { ColorSpace } from "$core";

import type { Surface } from "../backend";

/**
 * A canvas presented into. A WebGL 2 context belongs to one canvas, so the
 * backend draws into a canvas of its own, and a surface copies each frame
 * into its canvas' 2D context. Canvas 2D keeps the colour space its context
 * was made with, so a later change is drawn converted into it: the colours
 * stay right, but gamut outside sRGB is lost if the first space was sRGB.
 */
export class GlSurface implements Surface {
	private context: CanvasRenderingContext2D | undefined;

	constructor(readonly canvas: HTMLCanvasElement) {}

	configure(colorSpace: ColorSpace) {
		if (this.context) return;
		const context = this.canvas.getContext("2d", { colorSpace });
		if (!context) throw new Error("Couldn't create a 2D canvas context to present to.");
		this.context = context;
	}

	/**
	 * Replaces the canvas' pixels with `source`, the backend's canvas after its
	 * present pass. Both are the same size; `copy` keeps the premultiplied alpha as drawn.
	 */
	copyFrom(source: HTMLCanvasElement) {
		const context = this.context;
		if (!context) throw new Error("The surface presents before it's configured.");
		context.globalCompositeOperation = "copy";
		context.drawImage(source, 0, 0, this.canvas.width, this.canvas.height);
		context.globalCompositeOperation = "source-over";
	}

	destroy() {
		// Nothing to release: the canvas belongs to whoever made it.
	}
}
