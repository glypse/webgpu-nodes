import type {
	BlockBuffer,
	Dispatch,
	Draw,
	Encoder,
	PresentOptions,
	StorageBuffer,
	Surface,
	Texture,
} from "../backend";
import { GpuBlockBuffer } from "./blocks";
import type { GpuFrameTiming } from "./gpu-timer";
import type { MipGenerator } from "./mips";
import type { Presenter } from "./present";
import { GpuDispatch, GpuDraw } from "./program";
import { GpuSurface } from "./surface";
import { GpuTexture, gpuTextureOf, nativeOf } from "./texture";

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

/** The attachments of each texture, cleared: made once, since a pass copies its descriptors. */
const clearedAttachments = new WeakMap<Texture, GPURenderPassColorAttachment>();

/** An attachment of `texture`, starting transparent black. */
function cleared(texture: Texture): GPURenderPassColorAttachment {
	let attachment = clearedAttachments.get(texture);
	if (!attachment) {
		attachment = { view: firstLevel(nativeOf(texture)), loadOp: "clear", storeOp: "store" };
		clearedAttachments.set(texture, attachment);
	}
	return attachment;
}

/** What encoding needs from the backend's pipelines. */
export type EncoderTools = {
	presenter: Presenter;
	mips: MipGenerator;
	/** By the value they hold, the buffers others are filled from. */
	fills: Map<number, GPUBuffer>;
};

/**
 * Records one frame's commands into a WebGPU command encoder. A timing, when
 * given, is spread over the frame's first and last draws.
 */
export class GpuEncoder implements Encoder {
	readonly native: GPUCommandEncoder;
	private writes: Required<GPURenderPassTimestampWrites> | undefined;
	private uploads: { blocks: GpuBlockBuffer; bytes: Uint8Array }[] = [];

	constructor(
		private device: GPUDevice,
		private tools: EncoderTools,
		timing: GpuFrameTiming | undefined,
	) {
		this.native = device.createCommandEncoder();
		this.writes = timing?.pass();
	}

	/** Write the uploads, which must be done before the commands are submitted. */
	writeUploads(queue: GPUQueue) {
		for (const { blocks, bytes } of this.uploads) queue.writeBuffer(blocks.native, 0, bytes);
	}

	/** Release the blocks the uploads were made into; call once the commands are submitted. */
	releaseUploads() {
		for (const { blocks } of this.uploads) blocks.release();
		this.uploads = [];
	}

	discard() {
		this.releaseUploads();
	}

	upload(blocks: BlockBuffer, bytes: Uint8Array) {
		if (!(blocks instanceof GpuBlockBuffer))
			throw new Error("The blocks aren't a WebGPU buffer.");
		this.uploads.push({ blocks, bytes });
	}

	draw(draw: Draw, first: boolean, last: boolean) {
		if (!(draw instanceof GpuDraw)) throw new Error("The draw isn't a WebGPU draw.");
		this.drawInto(draw.targets.map(cleared), draw, first, last);
	}

	drawSurface(draw: Draw, surface: Surface, first: boolean, last: boolean) {
		if (!(draw instanceof GpuDraw)) throw new Error("The draw isn't a WebGPU draw.");
		if (!(surface instanceof GpuSurface))
			throw new Error("The surface isn't a WebGPU surface.");
		this.drawInto(
			[{ view: surface.currentView(), loadOp: "clear", storeOp: "store" }],
			draw,
			first,
			last,
		);
	}

	private drawInto(
		colorAttachments: GPURenderPassColorAttachment[],
		draw: GpuDraw,
		first: boolean,
		last: boolean,
	) {
		const writes = this.writes;
		const timestampWrites = writes && {
			querySet: writes.querySet,
			...(first ? { beginningOfPassWriteIndex: writes.beginningOfPassWriteIndex } : {}),
			...(last ? { endOfPassWriteIndex: writes.endOfPassWriteIndex } : {}),
		};
		const pass = this.native.beginRenderPass({
			colorAttachments,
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

	/**
	 * A value other than zero is copied from a buffer holding it: a queue write
	 * would land before the whole frame, not between its passes.
	 */
	fill(buffer: StorageBuffer, value: number) {
		if (buffer instanceof GpuTexture) {
			this.native.beginRenderPass({ colorAttachments: [cleared(buffer)] }).end();
			return;
		}
		// Only this backend's buffers reach it.
		const target = buffer as GPUBuffer;
		if (value === 0) {
			this.native.clearBuffer(target);
			return;
		}
		const { fills } = this.tools;
		let source = fills.get(value);
		if (!source || source.size < target.size) {
			// Not destroyed: commands not yet submitted may copy from it.
			source = this.device.createBuffer({
				size: target.size,
				usage: GPUBufferUsage.COPY_SRC,
				mappedAtCreation: true,
			});
			new Uint32Array(source.getMappedRange()).fill(value);
			source.unmap();
			fills.set(value, source);
		}
		this.native.copyBufferToBuffer(source, 0, target, 0, target.size);
	}

	copy(source: StorageBuffer, target: StorageBuffer, size: number) {
		// Only this backend's buffers reach it.
		this.native.copyBufferToBuffer(source as GPUBuffer, 0, target as GPUBuffer, 0, size);
	}

	generateMips(texture: Texture) {
		this.tools.mips.generate(this.native, nativeOf(texture));
	}

	present(source: Texture, target: Texture | Surface, options: PresentOptions) {
		const { colorSpace, premultiply } = options;
		if (target instanceof GpuSurface) {
			this.tools.presenter.encode(this.native, gpuTextureOf(source), target.currentView(), {
				format: target.format,
				colorSpace,
				premultiply,
			});
			return;
		}
		if (!(target instanceof GpuTexture)) throw new Error("The target isn't a WebGPU target.");
		this.tools.presenter.encode(this.native, gpuTextureOf(source), target.native.createView(), {
			format: target.native.format,
			colorSpace,
			premultiply,
		});
	}
}
