import type { ColorSpace } from "$core";

import type { Surface } from "../backend";

/** A canvas drawn with WebGPU. */
export class GpuSurface implements Surface {
	readonly format: GPUTextureFormat = navigator.gpu.getPreferredCanvasFormat();
	private context: GPUCanvasContext;

	constructor(
		private device: GPUDevice,
		canvas: HTMLCanvasElement,
	) {
		const context = canvas.getContext("webgpu");
		if (!context) throw new Error("Couldn't create a WebGPU canvas context.");
		this.context = context;
	}

	configure(colorSpace: ColorSpace) {
		this.context.configure({
			device: this.device,
			format: this.format,
			colorSpace,
			alphaMode: "premultiplied",
		});
	}

	/** The view of the frame the canvas presents next; valid while it's being encoded. */
	currentView(): GPUTextureView {
		return this.context.getCurrentTexture().createView();
	}

	destroy() {
		this.context.unconfigure();
	}
}
