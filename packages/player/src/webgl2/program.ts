import type { ColorSpace, GlslProgram, SamplerAddress, SamplerFilter, TextureFormat } from "$core";

import {
	type BlockBuffer,
	type DirectShader,
	type Draw,
	ProgramError,
	type ProgramInstance,
	type Shader,
	type Texture,
} from "../backend";
import type { ExportedShader } from "../exported";
import { GlBlockBuffer } from "./blocks";
import { created, type GlContext } from "./context";
import { directFragment } from "./direct";
import { finishLink, issueLink, type Link, whenLinked } from "./shader";
import { type GlTexture, glTextureOf } from "./texture";

/** `GL_INVALID_INDEX`: what `getUniformBlockIndex` returns for a block the shader doesn't use. */
const INVALID_INDEX = 0xffffffff;

type SamplerState = { filter: SamplerFilter; address: SamplerAddress };

/** A combined sampler of a shader: its texture unit, which of the program's textures it reads, and its state. */
export type SamplerSlot = SamplerState & { unit: number; texture: number };

/** A pass ready to be encoded: its blocks are at their slots, and its textures bound by the encoder. */
export class GlDraw implements Draw {
	constructor(
		readonly targets: readonly GlTexture[],
		readonly instance: GlInstance,
		readonly blocks: GlBlockBuffer,
		readonly frameOffset: number,
		readonly valuesOffset: number,
		readonly textures: readonly GlTexture[],
		/** The direct variant a draw into the canvas uses, instead of the instance's program. */
		readonly direct?: GlDirectShader,
	) {}
}

/**
 * A direct variant: a program whose fragment draws the canvas' colour, encoded as
 * `colorSpace` says. Its shader has the program's blocks and samplers, as its own program.
 */
export class GlDirectShader implements DirectShader {
	readonly kind = "direct" as const;

	constructor(
		readonly shader: GlShader,
		readonly colorSpace: ColorSpace,
	) {}
}

/** The fragment a direct variant of `program` is linked from, or undefined when it has none. */
export function directFragmentOf(program: ExportedShader): string | undefined {
	const glsl = program.glsl;
	if (glsl === undefined || "error" in glsl) return undefined;
	return directFragment(glsl.fragmentSource);
}

/** What a program needs of WebGL2 before it's linked: its GLSL, and the texture units its samplers bind to. */
export type PreparedShader = {
	readonly glsl: GlslProgram;
	readonly samplers: readonly SamplerSlot[];
};

/**
 * Checks `program` against this device and draws, and works out its samplers, without
 * linking anything. Its GLSL comes from core, which translates the WGSL on request; a
 * failure there or here throws a `ProgramError`.
 */
export function prepareShader(
	ctx: GlContext,
	program: ExportedShader,
	formats: readonly TextureFormat[],
): PreparedShader {
	const { limits } = ctx;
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

	return { glsl, samplers };
}

/** A program compiled for WebGL2, linked by `ready`, with the texture units its samplers are bound to. */
export class GlShader implements Shader {
	readonly kind = "render" as const;
	readonly glsl: GlslProgram;
	readonly samplers: readonly SamplerSlot[];
	private linkedProgram: WebGLProgram | undefined;
	private linking: Promise<void> | undefined;

	/** `fragmentSource` replaces the program's fragment shader: a direct variant's. */
	constructor(
		private readonly ctx: GlContext,
		readonly program: ExportedShader,
		prepared: PreparedShader,
		private readonly fragmentSource?: string,
	) {
		this.glsl = prepared.glsl;
		this.samplers = prepared.samplers;
	}

	linked(): boolean {
		return this.linkedProgram !== undefined;
	}

	/** The linked program: only once `ready` has resolved. */
	get glProgram(): WebGLProgram {
		if (!this.linkedProgram)
			throw new Error("The shader's program is read before it's linked.");
		return this.linkedProgram;
	}

	/**
	 * Links the program, once, without waiting for the driver until it's checked, so the
	 * programs a renderer links together link together. A failure is a `ProgramError`.
	 */
	ready(): Promise<void> {
		this.linking ??= new Promise((resolve, reject) => {
			const { gl } = this.ctx;
			const link = issueLink(
				gl,
				this.glsl.vertexSource,
				this.fragmentSource ?? this.glsl.fragmentSource,
			);
			whenLinked(gl, link, this.ctx.parallelCompile, () => {
				try {
					this.linkedProgram = bindLinked(gl, link, this.glsl);
					resolve();
				} catch (error) {
					reject(error instanceof Error ? error : new Error(String(error)));
				}
			});
		});
		return this.linking;
	}
}

/** Checks a linked program and binds its blocks and samplers, as its shader's draws need. */
function bindLinked(gl: WebGL2RenderingContext, link: Link, glsl: GlslProgram): WebGLProgram {
	const glProgram = finishLink(gl, link);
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
	return glProgram;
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

	recordDirect(
		direct: DirectShader,
		textures: readonly Texture[],
		blocks: BlockBuffer,
		frame: number,
		values: number,
	): GlDraw {
		if (!(direct instanceof GlDirectShader))
			throw new Error("The direct shader isn't a WebGL 2 shader.");
		if (!(blocks instanceof GlBlockBuffer))
			throw new Error("The blocks aren't a WebGL 2 buffer.");
		return new GlDraw([], this, blocks, frame, values, textures.map(glTextureOf), direct);
	}

	/** Bind what a draw reads: its blocks at its offsets, and its textures on the units of its samplers. */
	bind(draw: GlDraw) {
		const { gl } = this.ctx;
		// A direct variant has the program's blocks and samplers, at the same bindings and units.
		const shader = draw.direct?.shader ?? this.shader;
		const { program } = this.shader;
		gl.useProgram(shader.glProgram);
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
		shader.samplers.forEach((slot, i) => {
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
