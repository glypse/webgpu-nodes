import type { ShaderProgram } from "$core";

import type { Draw, ProgramInstance, Shader, Texture } from "../backend";
import { SlotBuffer } from "./slot-buffer";
import { nativeOf } from "./texture";

/** Bind groups kept for each program: one per set of textures it has read. */
const BIND_GROUP_CACHE_SIZE = 32;

/** A compiled program: its pipeline, and the layout of what it reads. */
export class GpuShader implements Shader {
	constructor(
		readonly program: ShaderProgram,
		readonly pipeline: GPURenderPipeline,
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

let nextId = 0;
const ids = new WeakMap<object, number>();
const idOf = (object: object): number => {
	let id = ids.get(object);
	if (id === undefined) ids.set(object, (id = nextId++));
	return id;
};

/**
 * A program's uniform buffer and slots, which its draws bind with dynamic
 * offsets: a pass runs many times in a command buffer when it's in a loop.
 */
export class GpuInstance implements ProgramInstance {
	private uniformBuffer: GPUBuffer;
	private frameSlots: SlotBuffer;
	private valueSlots: SlotBuffer;
	private bindGroups = new Map<string, GPUBindGroup>();

	constructor(
		private device: GPUDevice,
		private shader: GpuShader,
		private empty: GPUTexture,
		private samplers: readonly GPUSampler[],
	) {
		const { program } = shader;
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

	record(
		targets: readonly Texture[],
		textures: readonly Texture[],
		frame: ArrayBufferView,
		values: ArrayBufferView,
	): GpuDraw {
		const { program } = this.shader;
		const frameOffset = this.frameSlots.add(frame);
		const valuesOffset = this.valueSlots.add(values);
		const bindGroup = this.bindGroupOf(textures.map(nativeOf));
		// Dynamic offsets follow the order of the bindings.
		const offsets =
			program.frame.binding < program.frameValues.binding
				? [frameOffset, valuesOffset]
				: [valuesOffset, frameOffset];
		return new GpuDraw(targets, this.shader.pipeline, bindGroup, offsets);
	}

	/** The bind group reading `textures` and the blocks' current buffers. */
	private bindGroupOf(textures: readonly GPUTexture[]): GPUBindGroup {
		const { program } = this.shader;
		const frameBuffer = this.frameSlots.current;
		const valuesBuffer = this.valueSlots.current;
		const key = [frameBuffer, valuesBuffer, ...textures].map(idOf).join(",");
		const known = this.bindGroups.get(key);
		if (known) {
			// Most recently used last, so eviction drops the least recently used.
			this.bindGroups.delete(key);
			this.bindGroups.set(key, known);
			return known;
		}
		const bindGroup = this.device.createBindGroup({
			layout: this.shader.layout,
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
