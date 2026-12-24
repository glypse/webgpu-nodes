import type { ColorSpace } from "$core";

import type { FrameTiming, Surface } from "./backend";
import type { FrameInputs } from "./core";
import type { CompiledPlan, Renderer, Size } from "./renderer";

/**
 * Presents frames on a canvas, whose pixel size is the render resolution. It
 * remembers which frame the canvas shows, so a frame whose draws change nothing
 * the canvas shows isn't presented again.
 */
export class CanvasTarget {
	private surface: Surface;
	private index: number;
	private colorSpace: ColorSpace | undefined;
	/** The plan and record of the frame the canvas shows, until something clears the canvas. */
	private shows: { plan: CompiledPlan; record: number } | undefined;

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
		let cleared = false;
		if (this.canvas.width !== width || this.canvas.height !== height) {
			this.canvas.width = width;
			this.canvas.height = height;
			cleared = true;
		}
		if (colorSpace !== this.colorSpace) {
			this.colorSpace = colorSpace;
			this.surface.configure(colorSpace);
			cleared = true;
		}
		if (cleared) this.shows = undefined;
		return cleared;
	}

	/**
	 * Draws `frame` of `plan` onto the canvas, in the colour space it was configured
	 * with. Resolves with whether any work was submitted: a frame that only
	 * requests media draws nothing, and the canvas keeps what it shows.
	 */
	async render(plan: CompiledPlan, frame: FrameInputs, timing?: FrameTiming): Promise<boolean> {
		const { width, height } = this.canvas;
		if (width === 0 || height === 0 || !this.colorSpace) return false;
		// Read before the draw records, which is synchronous up to its first wait.
		const { shows } = this;
		const held = shows?.plan === plan && shows.record === plan.recorded;
		const drawn = await plan.draw(frame, {
			size: { width, height },
			colour: this.colorSpace,
			presentation: { to: "surface", index: this.index, premultiply: true, held },
			timing,
		});
		if (drawn.submitted) this.shows = { plan, record: drawn.record };
		return drawn.submitted;
	}

	destroy() {
		this.renderer.removeSurface(this.index);
		this.surface.destroy();
	}
}
