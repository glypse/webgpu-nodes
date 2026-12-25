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
	 * Replaces the canvas' pixels with the `width` by `height` picture at the
	 * bottom left of `source`, the backend's canvas after its present pass. That
	 * canvas is taller than the picture when it has grown for a larger surface,
	 * and WebGL's row 0 is its bottom, so the picture's rows are the last ones
	 * of the image. `copy` keeps the premultiplied alpha as drawn. A picture drawn
	 * directly, rather than presented from a texture, has its rows as the program
	 * drew them: `mirrored` turns them top for bottom, as a present's are.
	 */
	copyFrom(source: HTMLCanvasElement, width: number, height: number, mirrored = false) {
		const context = this.context;
		if (!context) throw new Error("The surface presents before it's configured.");
		context.globalCompositeOperation = "copy";
		if (mirrored) {
			context.save();
			context.setTransform(1, 0, 0, -1, 0, height);
		}
		context.drawImage(source, 0, source.height - height, width, height, 0, 0, width, height);
		if (mirrored) context.restore();
		context.globalCompositeOperation = "source-over";
	}

	destroy() {
		// Nothing to release: the canvas belongs to whoever made it.
	}
}
