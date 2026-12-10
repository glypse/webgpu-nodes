import type {
	ColorSpace,
	FrameRef,
	FrameValues,
	ShaderProgram,
	UniformScalar,
	UniformValue,
} from "$core";

import type { Draw, ProgramInstance, Texture } from "./backend";
import { DISPLAY_P3_FIELD, SIMULATION_DELTA_FIELD } from "./contract";
import type { TextureOf } from "./media";
import type { FrameInputs, Size } from "./renderer";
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

/**
 * A compiled program: one pass of a `CompiledPlan`. Packs the blocks its
 * draws read from the frame and the frame values, and hands them to its
 * backend instance, which keeps each draw's copy.
 */
export class CompiledProgram {
	private frameData: ArrayBuffer;
	private frameValuesData: ArrayBuffer;
	/** The uniform block as last written, which an update changes part of. */
	private uniformData: ArrayBuffer;
	/** The frame value block's fields, which a plan's update may point at other values. */
	private valueFields: ValueField[];
	/** The fields' references, one array for as long as the fields are the same. */
	private valueRefs: FrameRef[];
	private valueViews: Record<UniformScalar, Float32Array | Uint32Array | Int32Array>;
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
		readonly program: ShaderProgram,
		private instance: ProgramInstance,
	) {
		this.frameData = new ArrayBuffer(program.frame.size);
		this.uniformData = new ArrayBuffer(program.uniforms.size);
		this.frameValuesData = new ArrayBuffer(program.frameValues.size);
		this.valueViews = {
			f32: new Float32Array(this.frameValuesData),
			u32: new Uint32Array(this.frameValuesData),
			i32: new Int32Array(this.frameValuesData),
		};
		this.valueFields = this.fieldsOf(program.frameValues);
		this.valueRefs = this.valueFields.map((field) => field.ref);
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

	setUniforms(values: Readonly<Record<string, UniformValue>>) {
		this.uniformData = packBlock(this.program.uniforms, values);
		this.instance.writeUniforms(this.uniformData);
	}

	/** Change the uniforms `changes` names, keeping the others. */
	updateUniforms(changes: Readonly<Record<string, UniformValue>>) {
		packBlock(this.program.uniforms, changes, this.uniformData);
		this.instance.writeUniforms(this.uniformData);
	}

	/** Start recording the draws of a command buffer. */
	begin() {
		this.instance.begin();
	}

	/** Write what was recorded; call after the last `record` and before submitting. */
	flush() {
		this.instance.flush();
	}

	/**
	 * Record a pass drawing into `targets` (a colour attachment each, of the
	 * canvas' size), for a frame presented in `colorSpace`, reading
	 * `textureOf`'s textures. `simulationDelta` is the step of the
	 * simulation it computes something of.
	 */
	record(
		targets: readonly Texture[],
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
		const textures = this.program.textures.map((t) => textureOf(t.source));
		// GLSL ES 3.00 can't query a texture's level count, so the frame block carries it.
		this.program.textures.forEach((t, i) => {
			const texture = textures[i];
			if (t.levels !== undefined && texture) fields[t.levels] = texture.mipLevelCount;
		});
		packBlock(this.program.frame, fields, this.frameData);
		if (this.valueFields.length > 0 && frameValuesOf) {
			const values = frameValuesOf({ width: first?.width ?? 0, height: first?.height ?? 0 });
			values.prepare(this.valueRefs);
			for (const { ref, view, start, components } of this.valueFields) {
				for (let i = 0; i < components; i++) view[start + i] = values.component(ref, i);
			}
		}
		return this.instance.record(targets, textures, this.frameData, this.frameValuesData);
	}

	destroy() {
		this.instance.destroy();
	}
}
