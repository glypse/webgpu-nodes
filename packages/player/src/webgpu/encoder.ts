import type { Dispatch, Draw, Encoder, PresentOptions, Surface, Texture } from "../backend";
import type { GpuFrameTiming } from "./gpu-timer";
import type { MipGenerator } from "./mips";
import type { Presenter } from "./present";
import { GpuDispatch, GpuDraw } from "./program";
import { GpuSurface } from "./surface";
import { GpuTexture, nativeOf } from "./texture";

/** The first level of a texture, which a pass draws into: one level at a time, the rest are made after the pass. */
const firstLevelViews = new WeakMap<GPUTexture, GPUTextureView>();

function firstLevel(texture: GPUTexture): GPUTextureView {
	let view = firstLevelViews.get(texture);
	if (!view) {
		view = texture.createView({ baseMipLevel: 0, mipLevelCount: 1 });
		firstLevelViews.set(texture, view);
	}
	return view;
}

/** What encoding needs from the backend's pipelines. */
export type EncoderTools = { presenter: Presenter; mips: MipGenerator };

/**
 * Records one frame's commands into a WebGPU command encoder. A timing, when
 * given, is spread over the frame's first and last draws.
 */
export class GpuEncoder implements Encoder {
	readonly native: GPUCommandEncoder;
	private writes: Required<GPURenderPassTimestampWrites> | undefined;

	constructor(
		device: GPUDevice,
		private tools: EncoderTools,
		timing: GpuFrameTiming | undefined,
	) {
		this.native = device.createCommandEncoder();
		this.writes = timing?.pass();
	}

	draw(draw: Draw, first: boolean, last: boolean) {
		if (!(draw instanceof GpuDraw)) throw new Error("The draw isn't a WebGPU draw.");
		const writes = this.writes;
		const timestampWrites = writes && {
			querySet: writes.querySet,
			...(first ? { beginningOfPassWriteIndex: writes.beginningOfPassWriteIndex } : {}),
			...(last ? { endOfPassWriteIndex: writes.endOfPassWriteIndex } : {}),
		};
		const pass = this.native.beginRenderPass({
			colorAttachments: draw.targets.map((target) => ({
				view: firstLevel(nativeOf(target)),
				loadOp: "clear" as const,
				storeOp: "store" as const,
			})),
			...(first || last ? (timestampWrites ? { timestampWrites } : {}) : {}),
		});
		pass.setPipeline(draw.pipeline);
		pass.setBindGroup(0, draw.bindGroup, draw.offsets);
		pass.draw(3);
		pass.end();
	}

	dispatch(dispatch: Dispatch) {
		if (!(dispatch instanceof GpuDispatch))
			throw new Error("The dispatch isn't a WebGPU dispatch.");
		const pass = this.native.beginComputePass();
		pass.setPipeline(dispatch.pipeline);
		pass.setBindGroup(0, dispatch.bindGroup, dispatch.offsets);
		pass.dispatchWorkgroups(dispatch.groups[0], dispatch.groups[1], 1);
		pass.end();
	}

	generateMips(texture: Texture) {
		this.tools.mips.generate(this.native, nativeOf(texture));
	}

	present(source: Texture, target: Texture | Surface, options: PresentOptions) {
		const { colorSpace, premultiply } = options;
		if (target instanceof GpuSurface) {
			this.tools.presenter.encode(this.native, nativeOf(source), target.currentView(), {
				format: target.format,
				colorSpace,
				premultiply,
			});
			return;
		}
		if (!(target instanceof GpuTexture)) throw new Error("The target isn't a WebGPU target.");
		this.tools.presenter.encode(this.native, nativeOf(source), target.native.createView(), {
			format: target.native.format,
			colorSpace,
			premultiply,
		});
	}
}
