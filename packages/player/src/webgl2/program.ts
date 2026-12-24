import type { GlslProgram, SamplerAddress, SamplerFilter, TextureFormat } from "$core";

import {
	type BlockBuffer,
	type Draw,
	ProgramError,
	type ProgramInstance,
	type Shader,
	type Texture,
} from "../backend";
import type { ExportedShader } from "../exported";
import { GlBlockBuffer } from "./blocks";
import { created, type GlContext } from "./context";
import { finishLink, issueLink, type Link } from "./shader";
import { type GlTexture, glTextureOf } from "./texture";

/** `GL_INVALID_INDEX`: what `getUniformBlockIndex` returns for a block the shader doesn't use. */
const INVALID_INDEX = 0xffffffff;

type SamplerState = { filter: SamplerFilter; address: SamplerAddress };

/** A combined sampler of a shader: its texture unit, which of the program's textures it reads, and its state. */
type SamplerSlot = SamplerState & { unit: number; texture: number };

/** A program compiled for WebGL2, with the texture units its samplers are bound to. */
export class GlShader implements Shader {
	readonly kind = "render" as const;

	constructor(
		readonly program: ExportedShader,
		readonly glProgram: WebGLProgram,
		readonly samplers: readonly SamplerSlot[],
	) {}
}

/** A pass ready to be encoded: its blocks are at their slots, and its textures bound by the encoder. */
export class GlDraw implements Draw {
	constructor(
		readonly targets: readonly GlTexture[],
		readonly instance: GlInstance,
		readonly blocks: GlBlockBuffer,
		readonly frameOffset: number,
		readonly valuesOffset: number,
		readonly textures: readonly GlTexture[],
	) {}
}

/** A program whose link is issued: `finishShader` makes its `GlShader` once the link is checked. */
export type PendingShader = {
	readonly program: ExportedShader;
	readonly glsl: GlslProgram;
	readonly link: Link;
	readonly samplers: readonly SamplerSlot[];
};

/**
 * Issues the compile and link of `program` drawing into textures of `formats`,
 * without waiting for the driver. Its GLSL comes from core, which translates
 * the WGSL on request; a failure there or in the GLSL compiler throws a `ProgramError`.
 */
export function issueShader(
	ctx: GlContext,
	program: ExportedShader,
	formats: readonly TextureFormat[],
): PendingShader {
	const { gl, limits } = ctx;
	if (formats.length > limits.drawBuffers) {
		throw new ProgramError(
			[
				{
					message: `The program draws ${String(formats.length)} targets, and this device has ${String(limits.drawBuffers)} draw buffers.`,
				},
			],
			program.code ?? "",
		);
	}
	const glsl = glslOf(program);
	if (glsl.samplers.length > limits.textureUnits) {
		throw new ProgramError(
			[
				{
					message: `The program reads ${String(glsl.samplers.length)} textures, and this device has ${String(limits.textureUnits)} texture units.`,
				},
			],
			program.code ?? "",
		);
	}
	if (glsl.blocks.some((block) => block.binding >= limits.uniformBindings)) {
		throw new ProgramError(
			[
				{
					message: `A uniform block is bound past this device's ${String(limits.uniformBindings)} bindings.`,
				},
			],
			program.code ?? "",
		);
	}
	const samplers = glsl.samplers.map((sampler, unit): SamplerSlot => {
		const texture = program.textures.findIndex((t) => t.binding === sampler.texture);
		if (texture < 0) {
			throw new ProgramError(
				[
					{
						message: `The sampler ${sampler.name} reads texture ${String(sampler.texture)}, which the program doesn't declare.`,
					},
				],
				program.code ?? "",
			);
		}
		const state: SamplerState | undefined =
			sampler.sampler === null
				? { filter: "nearest", address: "clamp" }
				: program.samplers.find((s) => s.binding === sampler.sampler);
		if (!state) {
			throw new ProgramError(
				[
					{
						message: `The sampler ${sampler.name} uses sampler ${String(sampler.sampler)}, which the program doesn't declare.`,
					},
				],
				program.code ?? "",
			);
		}
		return { unit, texture, ...state };
	});

	const link = issueLink(gl, glsl.vertexSource, glsl.fragmentSource);
	return { program, glsl, link, samplers };
}

/** Checks a pending shader's link, which must have completed, and binds its blocks and samplers. */
export function finishShader(ctx: GlContext, pending: PendingShader): GlShader {
	const { gl } = ctx;
	const { program, glsl, samplers } = pending;
	const glProgram = finishLink(gl, pending.link);
	for (const block of glsl.blocks) {
		const index = gl.getUniformBlockIndex(glProgram, block.name);
		if (index !== INVALID_INDEX) gl.uniformBlockBinding(glProgram, index, block.binding);
	}
	gl.useProgram(glProgram);
	glsl.samplers.forEach((sampler, unit) => {
		const location = gl.getUniformLocation(glProgram, sampler.name);
		if (location !== null) gl.uniform1i(location, unit);
	});
	gl.useProgram(null);
	return new GlShader(program, glProgram, samplers);
}

function glslOf(program: ExportedShader): GlslProgram {
	const glsl = program.glsl;
	if (glsl === undefined) {
		throw new ProgramError(
			[{ message: "The program has no GLSL: its plan wasn't generated for WebGL 2." }],
			program.code ?? "",
		);
	}
	if ("error" in glsl) throw new ProgramError([{ message: glsl.error }], program.code ?? "");
	return glsl;
}

/**
 * A compiled program's uniform buffer and samplers. Its draws bind their blocks
 * as ranges of the encode's block buffer.
 */
export class GlInstance implements ProgramInstance {
	readonly kind = "render" as const;
	private uniformBuffer: WebGLBuffer;
	private samplers: WebGLSampler[];
	private unfiltered: WebGLSampler[];

	constructor(
		private readonly ctx: GlContext,
		private readonly shader: GlShader,
		private readonly empty: GlTexture,
	) {
		const { gl } = ctx;
		const { program } = shader;
		this.uniformBuffer = createBuffer(gl);
		gl.bindBuffer(gl.UNIFORM_BUFFER, this.uniformBuffer);
		gl.bufferData(gl.UNIFORM_BUFFER, program.uniforms.size, gl.DYNAMIC_DRAW);
		this.samplers = shader.samplers.map((s) => ctx.samplers.get(s.filter, s.address));
		// A 32-bit float texture can't be filtered without an extension, so it's read with these.
		this.unfiltered = shader.samplers.map((s) => ctx.samplers.get("nearest", s.address));
	}

	writeUniforms(data: ArrayBufferView) {
		const gl = this.ctx.gl;
		gl.bindBuffer(gl.UNIFORM_BUFFER, this.uniformBuffer);
		gl.bufferSubData(gl.UNIFORM_BUFFER, 0, data);
	}

	record(
		targets: readonly Texture[],
		textures: readonly Texture[],
		blocks: BlockBuffer,
		frame: number,
		values: number,
	): GlDraw {
		if (targets.length === 0) throw new Error("A draw needs a target.");
		if (!(blocks instanceof GlBlockBuffer))
			throw new Error("The blocks aren't a WebGL 2 buffer.");
		return new GlDraw(
			targets.map(glTextureOf),
			this,
			blocks,
			frame,
			values,
			textures.map(glTextureOf),
		);
	}

	/** Bind what a draw reads: its blocks at its offsets, and its textures on the units of its samplers. */
	bind(draw: GlDraw) {
		const { gl } = this.ctx;
		const { program } = this.shader;
		gl.useProgram(this.shader.glProgram);
		gl.bindBufferRange(
			gl.UNIFORM_BUFFER,
			program.frame.binding,
			draw.blocks.buffer,
			draw.frameOffset,
			program.frame.size,
		);
		gl.bindBufferRange(
			gl.UNIFORM_BUFFER,
			program.uniforms.binding,
			this.uniformBuffer,
			0,
			program.uniforms.size,
		);
		gl.bindBufferRange(
			gl.UNIFORM_BUFFER,
			program.frameValues.binding,
			draw.blocks.buffer,
			draw.valuesOffset,
			program.frameValues.size,
		);
		this.shader.samplers.forEach((slot, i) => {
			const texture = draw.textures[slot.texture] ?? this.empty;
			const float32 = texture.format.endsWith("32float");
			gl.activeTexture(gl.TEXTURE0 + slot.unit);
			gl.bindTexture(gl.TEXTURE_2D, texture.native);
			gl.bindSampler(slot.unit, (float32 ? this.unfiltered[i] : this.samplers[i]) ?? null);
		});
	}

	destroy() {
		this.ctx.gl.deleteBuffer(this.uniformBuffer);
	}
}

function createBuffer(gl: WebGL2RenderingContext): WebGLBuffer {
	return created(gl.createBuffer(), "a WebGL buffer");
}
