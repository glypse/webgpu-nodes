import type {
	BlockBuffer,
	ComputeInstance,
	ComputeShader,
	DirectShader,
	Dispatch,
	Draw,
	ProgramInstance,
	Shader,
	StorageBuffer,
	Texture,
} from "../backend";
import type { ExportedCompute, ExportedShader } from "../exported";
import { GpuBlockBuffer } from "./blocks";
import { gpuTextureOf, nativeOf } from "./texture";

/** Bind groups kept for each program: one per set of textures it has read. */
const BIND_GROUP_CACHE_SIZE = 32;

/** A compiled render program: its pipeline, and the layout of what it reads. */
export class GpuShader implements Shader {
	readonly kind = "render" as const;
	private linkedPipeline: GPURenderPipeline | undefined;
	private linking: Promise<void> | undefined;

	/** `link` makes the pipeline; it's called once, by `ready`. */
	constructor(
		readonly program: ExportedShader,
		readonly layout: GPUBindGroupLayout,
		private readonly link: () => Promise<GPURenderPipeline>,
	) {}

	/** The pipeline: only once `ready` has resolved. */
	get pipeline(): GPURenderPipeline {
		if (!this.linkedPipeline)
			throw new Error("The shader's pipeline is read before it's linked.");
		return this.linkedPipeline;
	}

	linked(): boolean {
		return this.linkedPipeline !== undefined;
	}

	ready(): Promise<void> {
		this.linking ??= this.link().then((pipeline) => {
			this.linkedPipeline = pipeline;
		});
		return this.linking;
	}
}

/** A compiled compute program: its pipeline, and the layout of what it reads and writes. */
export class GpuComputeShader implements ComputeShader {
	readonly kind = "compute" as const;

	constructor(
		readonly program: ExportedCompute,
		readonly pipeline: GPUComputePipeline,
		readonly layout: GPUBindGroupLayout,
	) {}
}

/** A compiled direct variant: a render pipeline drawing into a canvas, sharing its shader's layout. */
export class GpuDirectShader implements DirectShader {
	readonly kind = "direct" as const;

	constructor(readonly pipeline: GPURenderPipeline) {}
}

/** A pass ready to be encoded: its blocks are in slots, bound by the offsets. */
export class GpuDraw implements Draw {
	constructor(
		readonly targets: readonly Texture[],
		readonly pipeline: GPURenderPipeline,
		readonly bindGroup: GPUBindGroup,
		/** Dynamic offsets, in the order of the bindings that have one. */
		readonly offsets: number[],
	) {}
}

/** A compute pass ready to be encoded, like a `GpuDraw` over its workgroups. */
export class GpuDispatch implements Dispatch {
	constructor(
		readonly groups: readonly [number, number],
		readonly pipeline: GPUComputePipeline,
		readonly bindGroup: GPUBindGroup,
		readonly offsets: number[],
	) {}
}

let nextId = 0;
const ids = new WeakMap<object, number>();
const idOf = (object: object): number => {
	let id = ids.get(object);
	if (id === undefined) ids.set(object, (id = nextId++));
	return id;
};

/** Folds one object's id into a bind group's hash, without a string or an array. */
const mix = (hash: number, object: object): number => (Math.imul(hash, 31) + idOf(object)) | 0;

/** Whether two lists hold the same objects, in order. */
function sameObjects<T>(a: readonly T[], b: readonly T[]): boolean {
	if (a.length !== b.length) return false;
	for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
	return true;
}

/** A bind group, and the objects it was made of, so a draw that reads the same ones reuses it. */
type CachedBindGroup = {
	readonly blocks: GpuBlockBuffer;
	readonly storage: readonly Texture[];
	readonly textures: readonly Texture[];
	readonly buffers: readonly StorageBuffer[];
	readonly group: GPUBindGroup;
};

/**
 * What a program's instances share: its uniform buffer and the bind groups
 * reading the blocks, which are in the encode's block buffer.
 */
class GpuBlocks {
	readonly uniformBuffer: GPUBuffer;
	/** Keyed by a hash of the objects, each entry checked against them. Most recently used last. */
	private bindGroups = new Map<number, CachedBindGroup>();
	/** The dynamic offsets of the draw being recorded: each draw is encoded before the next is recorded. */
	private offsetsOut: number[] = [0, 0];

	constructor(
		private device: GPUDevice,
		private program: ExportedShader | ExportedCompute,
		private layout: GPUBindGroupLayout,
		private empty: GPUTexture,
		private samplers: readonly GPUSampler[],
	) {
		this.uniformBuffer = device.createBuffer({
			size: program.uniforms.size,
			usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
		});
	}

	writeUniforms(data: ArrayBufferView) {
		this.device.queue.writeBuffer(this.uniformBuffer, 0, data);
	}

	/**
	 * Dynamic offsets for a draw's blocks, in the order of the bindings that have one. The
	 * array is shared by the draws of this program: a draw is encoded before the next is recorded,
	 * and the encoder copies the offsets when it sets them.
	 */
	offsets(frame: number, values: number): number[] {
		const out = this.offsetsOut;
		if (this.program.frame.binding < this.program.frameValues.binding) {
			out[0] = frame;
			out[1] = values;
		} else {
			out[0] = values;
			out[1] = frame;
		}
		return out;
	}

	/** The bind group reading `textures` and writing `storage`, with the blocks in `blocks`. */
	bindGroupOf(
		blocks: GpuBlockBuffer,
		storage: readonly Texture[],
		textures: readonly Texture[],
		buffers: readonly StorageBuffer[] = [],
	): GPUBindGroup {
		const { program } = this;
		let key = idOf(blocks);
		for (const target of storage) key = mix(key, target);
		for (const texture of textures) key = mix(key, texture);
		for (const buffer of buffers) key = mix(key, buffer);
		const known = this.bindGroups.get(key);
		if (
			known?.blocks === blocks &&
			sameObjects(known.storage, storage) &&
			sameObjects(known.textures, textures) &&
			sameObjects(known.buffers, buffers)
		) {
			// Most recently used last, so eviction drops the least recently used.
			this.bindGroups.delete(key);
			this.bindGroups.set(key, known);
			return known.group;
		}
		const written = "storage" in program ? program.storage : [];
		const bindGroup = this.device.createBindGroup({
			layout: this.layout,
			entries: [
				{
					binding: program.frame.binding,
					resource: { buffer: blocks.native, size: program.frame.size },
				},
				{
					binding: program.uniforms.binding,
					resource: { buffer: this.uniformBuffer },
				},
				{
					binding: program.frameValues.binding,
					resource: { buffer: blocks.native, size: program.frameValues.size },
				},
				...program.textures.map((t, i) => {
					const texture = textures[i];
					return {
						binding: t.binding,
						resource: texture
							? gpuTextureOf(texture).sampled()
							: this.empty.createView(),
					};
				}),
				...program.samplers.map((s, i) => ({
					binding: s.binding,
					// eslint-disable-next-line @typescript-eslint/no-non-null-assertion -- one per program sampler
					resource: this.samplers[i]!,
				})),
				...written.map((s, i) => {
					const target = storage[i];
					if (!target) throw new Error("A compute program's storage texture isn't made.");
					return {
						binding: s.binding,
						resource: nativeOf(target).createView({
							baseMipLevel: 0,
							mipLevelCount: 1,
						}),
					};
				}),
				...(program.buffers ?? []).map((b, i) => {
					const buffer = buffers[i];
					// Only this backend's buffers, one per program buffer, reach it.
					return { binding: b.binding, resource: { buffer: buffer as GPUBuffer } };
				}),
			],
		});
		this.bindGroups.set(key, {
			blocks,
			storage: storage.slice(),
			textures: textures.slice(),
			buffers: buffers.slice(),
			group: bindGroup,
		});
		for (const old of this.bindGroups.keys()) {
			if (this.bindGroups.size <= BIND_GROUP_CACHE_SIZE) break;
			this.bindGroups.delete(old);
		}
		return bindGroup;
	}

	destroy() {
		this.uniformBuffer.destroy();
		this.bindGroups.clear();
	}
}

/** The block buffer a draw was given, which only this backend's buffers are. */
function gpuBlocksOf(blocks: BlockBuffer): GpuBlockBuffer {
	if (!(blocks instanceof GpuBlockBuffer)) throw new Error("The blocks aren't a WebGPU buffer.");
	return blocks;
}

/**
 * A render program's uniform buffer and bind groups. Its draws bind their blocks
 * at their offsets in the encode's block buffer.
 */
export class GpuInstance implements ProgramInstance {
	readonly kind = "render" as const;
	private blocks: GpuBlocks;

	constructor(
		device: GPUDevice,
		private shader: GpuShader,
		empty: GPUTexture,
		samplers: readonly GPUSampler[],
	) {
		this.blocks = new GpuBlocks(device, shader.program, shader.layout, empty, samplers);
	}

	writeUniforms(data: ArrayBufferView) {
		this.blocks.writeUniforms(data);
	}

	record(
		targets: readonly Texture[],
		textures: readonly Texture[],
		blocks: BlockBuffer,
		frame: number,
		values: number,
		buffers?: readonly StorageBuffer[],
	): GpuDraw {
		const gpu = gpuBlocksOf(blocks);
		const bindGroup = this.blocks.bindGroupOf(gpu, [], textures, buffers);
		return new GpuDraw(
			targets,
			this.shader.pipeline,
			bindGroup,
			this.blocks.offsets(frame, values),
		);
	}

	recordDirect(
		direct: DirectShader,
		textures: readonly Texture[],
		blocks: BlockBuffer,
		frame: number,
		values: number,
		buffers?: readonly StorageBuffer[],
	): GpuDraw {
		if (!(direct instanceof GpuDirectShader))
			throw new Error("The direct shader isn't a WebGPU shader.");
		const bindGroup = this.blocks.bindGroupOf(gpuBlocksOf(blocks), [], textures, buffers);
		return new GpuDraw([], direct.pipeline, bindGroup, this.blocks.offsets(frame, values));
	}

	destroy() {
		this.blocks.destroy();
	}
}

/** A compute program's bind groups, as a `GpuInstance` has for a render program. */
export class GpuComputeInstance implements ComputeInstance {
	readonly kind = "compute" as const;
	private blocks: GpuBlocks;

	constructor(
		device: GPUDevice,
		private shader: GpuComputeShader,
		empty: GPUTexture,
		samplers: readonly GPUSampler[],
	) {
		this.blocks = new GpuBlocks(device, shader.program, shader.layout, empty, samplers);
	}

	writeUniforms(data: ArrayBufferView) {
		this.blocks.writeUniforms(data);
	}

	record(
		storage: readonly Texture[],
		textures: readonly Texture[],
		groups: readonly [number, number],
		blocks: BlockBuffer,
		frame: number,
		values: number,
		buffers?: readonly StorageBuffer[],
	): GpuDispatch {
		const bindGroup = this.blocks.bindGroupOf(gpuBlocksOf(blocks), storage, textures, buffers);
		return new GpuDispatch(
			groups,
			this.shader.pipeline,
			bindGroup,
			this.blocks.offsets(frame, values),
		);
	}

	destroy() {
		this.blocks.destroy();
	}
}
