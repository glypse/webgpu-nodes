import type { ColorSpace, FrameProgram } from "$core";

import type { FrameTiming, Surface } from "./backend";
import type { CompiledPlan, FrameInputs, Renderer, Size } from "./renderer";
import type { SimulationState } from "./simulation";

let nextSlot = 0;

/** Presents frames on a canvas, whose pixel size is the render resolution. */
export class CanvasTarget<F = FrameProgram> {
	private surface: Surface;
	private colorSpace: ColorSpace | undefined;
	/** Each canvas target draws into its own linear texture. */
	private slot = `canvas-${String(nextSlot++)}`;

	constructor(
		private renderer: Renderer<F>,
		readonly canvas: HTMLCanvasElement,
	) {
		this.surface = renderer.backend.createSurface(canvas);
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

	render(
		plan: CompiledPlan<F>,
		frame: FrameInputs,
		state: SimulationState,
		timing?: FrameTiming,
	) {
		const { width, height } = this.canvas;
		if (width === 0 || height === 0 || !this.colorSpace) return;
		const { backend } = this.renderer;
		const linear = this.renderer.linearTexture(this.slot, { width, height });
		const encoder = backend.createEncoder(timing);
		plan.encode(encoder, linear, frame, this.colorSpace, state);
		encoder.present(linear, this.surface, { colorSpace: this.colorSpace, premultiply: true });
		backend.submit(encoder);
	}

	destroy() {
		this.surface.destroy();
		this.renderer.releaseLinearTexture(this.slot);
	}
}
