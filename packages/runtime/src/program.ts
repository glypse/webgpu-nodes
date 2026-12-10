import {
	type ColorSpace,
	DISPLAY_P3_FIELD,
	type FrameRef,
	type FrameValues,
	type ShaderProgram,
	SIMULATION_DELTA_FIELD,
	type UniformScalar,
	type UniformValue,
} from "$core";

import type { TextureOf } from "./media";
import type { FrameInputs, Size } from "./renderer";
import { SlotBuffer } from "./slots";
import { type BlockValue, packBlock } from "./uniforms";

/** The frame values of a pass of the size given, which its program reads. */
export type FrameValuesOf = (passSize: Size) => FrameValues;

/** A field of the frame value block: the value it holds, and where it's written. */
type ValueField = {
	ref: FrameRef;
	view: Float32Array | Uint32Array | Int32Array;
	start: number;
	components: number;
};

/** Bind groups kept for each program: one per set of textures it has read. */
const BIND_GROUP_CACHE_SIZE = 32;

/** A pass ready to be encoded: its blocks are in slots, bound by the offsets. */
export type Draw = {
	pipeline: GPURenderPipeline;
	bindGroup: GPUBindGroup;
	/** Dynamic offsets, in the order of the bindings that have one. */
	offsets: number[];
	targets: GPUTexture[];
};

let nextId = 0;
const ids = new WeakMap<object, number>();
const idOf = (object: object): number => {
	let id = ids.get(object);
	if (id === undefined) ids.set(object, (id = nextId++));
	return id;
};

/**
 * A compiled program with its own uniform buffers: one pass of a
 * `CompiledPlan`. A pass runs many times in a command buffer when it's in
 * a loop, so the frame and frame value blocks have a slot for each draw.
 */
export class CompiledProgram {
	private frameData: ArrayBuffer;
	private frameValuesData: ArrayBuffer;
	private frameSlots: SlotBuffer;
	private valueSlots: SlotBuffer;
	private uniformBuffer: GPUBuffer;
	/** The uniform block as last written, which an update changes part of. */
	private uniformData: ArrayBuffer;
	/** The frame value block's fields, which a plan's update may point at other values. */
	private valueFields: ValueField[];
	/** The fields' references, one array for as long as the fields are the same. */
	private valueRefs: FrameRef[];
	private valueViews: Record<UniformScalar, Float32Array | Uint32Array | Int32Array>;
	private bindGroups = new Map<string, GPUBindGroup>();
	private readonly resolution: number[] = [0, 0];
	/** The frame block's values, rewritten for each draw rather than built anew. */
	private frameFields: Record<string, BlockValue> = {
		time: 0,
		delta: 0,
		frame: 0,
		resolution: this.resolution,
		[DISPLAY_P3_FIELD]: 0,
		[SIMULATION_DELTA_FIELD]: 0,
	};

	constructor(
		private device: GPUDevice,
		readonly program: ShaderProgram,
		readonly pipeline: GPURenderPipeline,
		private layout: GPUBindGroupLayout,
		private empty: GPUTexture,
		private samplers: readonly GPUSampler[],
	) {
		this.frameData = new ArrayBuffer(program.frame.size);
		this.frameSlots = new SlotBuffer(device, program.frame.size);
		this.uniformBuffer = device.createBuffer({
			size: program.uniforms.size,
			usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
		});
		this.uniformData = new ArrayBuffer(program.uniforms.size);
		this.frameValuesData = new ArrayBuffer(program.frameValues.size);
		this.valueViews = {
			f32: new Float32Array(this.frameValuesData),
			u32: new Uint32Array(this.frameValuesData),
			i32: new Int32Array(this.frameValuesData),
		};
		this.valueFields = this.fieldsOf(program.frameValues);
		this.valueRefs = this.valueFields.map((field) => field.ref);
		this.valueSlots = new SlotBuffer(device, program.frameValues.size);
	}

	/** Read the frame values from where `program` (the same code as before) says. */
	setFrameValues(frameValues: ShaderProgram["frameValues"]) {
		this.valueFields = this.fieldsOf(frameValues);
		this.valueRefs = this.valueFields.map((field) => field.ref);
	}

	private fieldsOf(frameValues: ShaderProgram["frameValues"]): ValueField[] {
		return Object.values(frameValues.fields).map((field) => ({
			ref: field.ref,
			view: this.valueViews[field.scalar],
			start: field.offset / 4,
			components: field.components,
		}));
	}

	/** The bind group reading `textures` and the blocks' current buffers. */
	private bindGroupOf(textures: readonly GPUTexture[]): GPUBindGroup {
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
			layout: this.layout,
			entries: [
				{
					binding: this.program.frame.binding,
					resource: { buffer: frameBuffer, size: this.program.frame.size },
				},
				{
					binding: this.program.uniforms.binding,
					resource: { buffer: this.uniformBuffer },
				},
				{
					binding: this.program.frameValues.binding,
					resource: { buffer: valuesBuffer, size: this.program.frameValues.size },
				},
				...this.program.textures.map((t, i) => ({
					binding: t.binding,
					resource: (textures[i] ?? this.empty).createView(),
				})),
				...this.program.samplers.map((s, i) => ({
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

	setUniforms(values: Readonly<Record<string, UniformValue>>) {
		this.uniformData = packBlock(this.program.uniforms, values);
		this.device.queue.writeBuffer(this.uniformBuffer, 0, this.uniformData);
	}

	/** Change the uniforms `changes` names, keeping the others. */
	updateUniforms(changes: Readonly<Record<string, UniformValue>>) {
		packBlock(this.program.uniforms, changes, this.uniformData);
		this.device.queue.writeBuffer(this.uniformBuffer, 0, this.uniformData);
	}

	/** Start recording the draws of a command buffer. */
	begin() {
		this.frameSlots.begin();
		this.valueSlots.begin();
	}

	/** Write what was recorded; call after the last `record` and before submitting. */
	flush() {
		this.frameSlots.flush();
		this.valueSlots.flush();
	}

	/**
	 * Record a pass drawing into `targets` (a colour attachment each, of the
	 * canvas' size), for a frame presented in `colorSpace`, reading
	 * `textureOf`'s textures. `simulationDelta` is the step of the
	 * simulation it computes something of.
	 */
	record(
		targets: readonly GPUTexture[],
		frame: FrameInputs,
		colorSpace: ColorSpace,
		textureOf: TextureOf,
		{
			simulationDelta = 0,
			frameValuesOf,
		}: {
			simulationDelta?: number;
			frameValuesOf?: FrameValuesOf;
		} = {},
	): Draw {
		const [first] = targets;
		const fields = this.frameFields;
		fields.time = frame.time;
		fields.delta = frame.delta;
		fields.frame = frame.frame;
		this.resolution[0] = first?.width ?? 0;
		this.resolution[1] = first?.height ?? 0;
		fields[DISPLAY_P3_FIELD] = colorSpace === "display-p3" ? 1 : 0;
		fields[SIMULATION_DELTA_FIELD] = simulationDelta;
		packBlock(this.program.frame, fields, this.frameData);
		const frameOffset = this.frameSlots.add(this.frameData);
		if (this.valueFields.length > 0 && frameValuesOf) {
			const values = frameValuesOf({ width: first?.width ?? 0, height: first?.height ?? 0 });
			values.prepare(this.valueRefs);
			for (const { ref, view, start, components } of this.valueFields) {
				for (let i = 0; i < components; i++) view[start + i] = values.component(ref, i);
			}
		}
		const valuesOffset = this.valueSlots.add(this.frameValuesData);
		const bindGroup = this.bindGroupOf(this.program.textures.map((t) => textureOf(t.source)));
		// Dynamic offsets follow the order of the bindings.
		const offsets =
			this.program.frame.binding < this.program.frameValues.binding
				? [frameOffset, valuesOffset]
				: [valuesOffset, frameOffset];
		return { pipeline: this.pipeline, bindGroup, offsets, targets: [...targets] };
	}

	destroy() {
		this.frameSlots.destroy();
		this.valueSlots.destroy();
		this.uniformBuffer.destroy();
		this.bindGroups.clear();
	}
}

const firstLevelViews = new WeakMap<GPUTexture, GPUTextureView>();

/** A view of a texture's first level, which a pass draws into: one level at a time, the rest are made after the pass. */
function firstLevel(texture: GPUTexture): GPUTextureView {
	let view = firstLevelViews.get(texture);
	if (!view) {
		view = texture.createView({ baseMipLevel: 0, mipLevelCount: 1 });
		firstLevelViews.set(texture, view);
	}
	return view;
}

/** Encode a recorded pass. */
export function encodeDraw(
	encoder: GPUCommandEncoder,
	draw: Draw,
	timestampWrites?: GPURenderPassTimestampWrites,
) {
	const pass = encoder.beginRenderPass({
		colorAttachments: draw.targets.map((target) => ({
			view: firstLevel(target),
			loadOp: "clear" as const,
			storeOp: "store" as const,
		})),
		...(timestampWrites ? { timestampWrites } : {}),
	});
	pass.setPipeline(draw.pipeline);
	pass.setBindGroup(0, draw.bindGroup, draw.offsets);
	pass.draw(3);
	pass.end();
}
