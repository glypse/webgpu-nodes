import type { ColorSpace } from "$core";

import type { FrameTiming, Surface } from "./backend";
import type { FrameInputs } from "./core";
import type { CompiledPlan, Renderer, Size } from "./renderer";

/** Presents frames on a canvas, whose pixel size is the render resolution. */
export class CanvasTarget {
	private surface: Surface;
	private index: number;
	private colorSpace: ColorSpace | undefined;

	constructor(
		private renderer: Renderer,
		readonly canvas: HTMLCanvasElement,
	) {
		this.surface = renderer.backend.createSurface(canvas);
		this.index = renderer.addSurface(this.surface);
	}

	/**
	 * Set the resolution and colour space; cheap when nothing changed.
	 * Returns whether the canvas was cleared, which either change does.
	 */
	configure({ width, height }: Size, colorSpace: ColorSpace): boolean {
		// A canvas can't present at zero size, e.g. before it's laid out.
		if (width === 0 || height === 0) return false;
		const resized = this.canvas.width !== width || this.canvas.height !== height;
		if (this.canvas.width !== width) this.canvas.width = width;
		if (this.canvas.height !== height) this.canvas.height = height;
		if (colorSpace === this.colorSpace) return resized;
		this.colorSpace = colorSpace;
		this.surface.configure(colorSpace);
		return true;
	}

	/** Draws `frame` of `plan` onto the canvas, in the colour space it was configured with. */
	async render(plan: CompiledPlan, frame: FrameInputs, timing?: FrameTiming) {
		const { width, height } = this.canvas;
		if (width === 0 || height === 0 || !this.colorSpace) return;
		await plan.draw(frame, {
			size: { width, height },
			colour: this.colorSpace,
			presentation: { to: "surface", index: this.index, premultiply: true },
			timing,
		});
	}

	destroy() {
		this.renderer.removeSurface(this.index);
		this.surface.destroy();
	}
}
