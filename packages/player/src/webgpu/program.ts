import type {
	ComputeInstance,
	ComputeShader,
	Dispatch,
	Draw,
	ProgramInstance,
	Shader,
	StorageBuffer,
	Texture,
} from "../backend";
import type { ExportedCompute, ExportedShader } from "../exported";
import { SlotBuffer } from "./slot-buffer";
import { nativeOf } from "./texture";

/** Bind groups kept for each program: one per set of textures it has read. */
const BIND_GROUP_CACHE_SIZE = 32;

/** A compiled render program: its pipeline, and the layout of what it reads. */
export class GpuShader implements Shader {
	readonly kind = "render" as const;

	constructor(
		readonly program: ExportedShader,
		readonly pipeline: GPURenderPipeline,
		readonly layout: GPUBindGroupLayout,
	) {}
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

/**
 * What a program's instances share: its uniform buffer, the slots of its frame
 * and value blocks, and the bind groups reading them.
 */
class GpuBlocks {
	readonly uniformBuffer: GPUBuffer;
	readonly frameSlots: SlotBuffer;
	readonly valueSlots: SlotBuffer;
	private bindGroups = new Map<string, GPUBindGroup>();

	constructor(
		private device: GPUDevice,
		private program: ExportedShader | ExportedCompute,
		private layout: GPUBindGroupLayout,
		private empty: GPUTexture,
		private samplers: readonly GPUSampler[],
	) {
		this.frameSlots = new SlotBuffer(device, program.frame.size);
		this.valueSlots = new SlotBuffer(device, program.frameValues.size);
		this.uniformBuffer = device.createBuffer({
			size: program.uniforms.size,
			usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
		});
	}

	writeUniforms(data: ArrayBufferView) {
		this.device.queue.writeBuffer(this.uniformBuffer, 0, data);
	}

	begin() {
		this.frameSlots.begin();
		this.valueSlots.begin();
	}

	flush() {
		this.frameSlots.flush();
		this.valueSlots.flush();
	}

	/** Dynamic offsets for a draw's blocks, in the order of the bindings that have one. */
	offsets(frame: number, values: number): number[] {
		return this.program.frame.binding < this.program.frameValues.binding
			? [frame, values]
			: [values, frame];
	}

	/** The bind group reading `textures` and writing `storage`, with the blocks' current buffers. */
	bindGroupOf(
		storage: readonly GPUTexture[],
		textures: readonly GPUTexture[],
		buffers: readonly StorageBuffer[] = [],
	): GPUBindGroup {
		const { program } = this;
		const frameBuffer = this.frameSlots.current;
		const valuesBuffer = this.valueSlots.current;
		const key = [frameBuffer, valuesBuffer, ...storage, ...textures, ...buffers]
			.map(idOf)
			.join(",");
		const known = this.bindGroups.get(key);
		if (known) {
			// Most recently used last, so eviction drops the least recently used.
			this.bindGroups.delete(key);
			this.bindGroups.set(key, known);
			return known;
		}
		const written = "storage" in program ? program.storage : [];
		const bindGroup = this.device.createBindGroup({
			layout: this.layout,
			entries: [
				{
					binding: program.frame.binding,
					resource: { buffer: frameBuffer, size: program.frame.size },
				},
				{
					binding: program.uniforms.binding,
					resource: { buffer: this.uniformBuffer },
				},
				{
					binding: program.frameValues.binding,
					resource: { buffer: valuesBuffer, size: program.frameValues.size },
				},
				...program.textures.map((t, i) => ({
					binding: t.binding,
					resource: (textures[i] ?? this.empty).createView(),
				})),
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
						resource: target.createView({ baseMipLevel: 0, mipLevelCount: 1 }),
					};
				}),
				...(program.buffers ?? []).map((b, i) => {
					const buffer = buffers[i];
					// Only this backend's buffers, one per program buffer, reach it.
					return { binding: b.binding, resource: { buffer: buffer as GPUBuffer } };
				}),
			],
		});
		this.bindGroups.set(key, bindGroup);
		for (const old of this.bindGroups.keys()) {
			if (this.bindGroups.size <= BIND_GROUP_CACHE_SIZE) break;
			this.bindGroups.delete(old);
		}
		return bindGroup;
	}

	destroy() {
		this.frameSlots.destroy();
		this.valueSlots.destroy();
		this.uniformBuffer.destroy();
		this.bindGroups.clear();
	}
}

/**
 * A render program's uniform buffer and slots, which its draws bind with dynamic
 * offsets: a pass runs many times in a command buffer when it's in a loop.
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

	begin() {
		this.blocks.begin();
	}

	flush() {
		this.blocks.flush();
	}

	record(
		targets: readonly Texture[],
		textures: readonly Texture[],
		frame: ArrayBufferView,
		values: ArrayBufferView,
		buffers?: readonly StorageBuffer[],
	): GpuDraw {
		const frameOffset = this.blocks.frameSlots.add(frame);
		const valuesOffset = this.blocks.valueSlots.add(values);
		const bindGroup = this.blocks.bindGroupOf([], textures.map(nativeOf), buffers);
		return new GpuDraw(
			targets,
			this.shader.pipeline,
			bindGroup,
			this.blocks.offsets(frameOffset, valuesOffset),
		);
	}

	destroy() {
		this.blocks.destroy();
	}
}

/** A compute program's slots and bind groups, as a `GpuInstance` has for a render program. */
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

	begin() {
		this.blocks.begin();
	}

	flush() {
		this.blocks.flush();
	}

	record(
		storage: readonly Texture[],
		textures: readonly Texture[],
		groups: readonly [number, number],
		frame: ArrayBufferView,
		values: ArrayBufferView,
		buffers?: readonly StorageBuffer[],
	): GpuDispatch {
		const frameOffset = this.blocks.frameSlots.add(frame);
		const valuesOffset = this.blocks.valueSlots.add(values);
		const bindGroup = this.blocks.bindGroupOf(
			storage.map(nativeOf),
			textures.map(nativeOf),
			buffers,
		);
		return new GpuDispatch(
			groups,
			this.shader.pipeline,
			bindGroup,
			this.blocks.offsets(frameOffset, valuesOffset),
		);
	}

	destroy() {
		this.blocks.destroy();
	}
}
