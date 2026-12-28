import type { TextureFormat } from "$core";

import {
	type Backend,
	type BlockStore,
	type ComputeInstance,
	type ComputeShader,
	type DeviceLost,
	type DirectShader,
	type Encoder,
	type FrameTimer,
	type FrameTiming,
	type PresentOptions,
	ProgramError,
	type ProgramInstance,
	type Shader,
	type Surface,
	type Texture,
	type TextureSpec,
} from "../backend";
import type { ExportedShader } from "../exported";
import { GlBlockStore } from "./blocks";
import { created, type GlContext, takeGlErrors } from "./context";
import { GlEncoder } from "./encoder";
import { GL_FORMATS } from "./formats";
import { Framebuffers } from "./framebuffers";
import { MipGenerator } from "./mips";
import { Presenter, setEncoding } from "./present";
import { directFragmentOf, GlDirectShader, GlInstance, GlShader, prepareShader } from "./program";
import { SamplerCache } from "./sampler";
import { soon } from "./soon";
import { GlSurface } from "./surface";
import { GlTexture, type GlTextureInfo, glTextureOf } from "./texture";
import type { GlFrameTiming } from "./timer";
import { MediaUploader, type Uploaded } from "./upload";

const CONTEXT_ATTRIBUTES: WebGLContextAttributes = {
	alpha: true,
	antialias: false,
	depth: false,
	stencil: false,
	premultipliedAlpha: true,
	// Surfaces copy the picture in the task that drew it, so the buffer needn't be kept.
	preserveDrawingBuffer: false,
};

/** The format media is uploaded to: linear, as the programs draw. */
const MEDIA_FORMAT: TextureFormat = "rgba16float";

/** Makes a context's frame timer, or none when the context can't time frames. */
export type GlTimerFactory = (gl: WebGL2RenderingContext) => FrameTimer | undefined;

/**
 * The `Backend` on WebGL2. Its context draws into a canvas of its own, and
 * each surface presents a copy of the frame to its canvas (see `GlSurface`).
 */
export class WebGl2Backend implements Backend {
	onError: (message: string) => void = () => undefined;
	/** Times frames on the GPU, when a timer was made for the context. */
	readonly timer: FrameTimer | undefined;
	readonly emptyTexture: GlTexture;
	/** Resolves when the context is lost; a new backend is needed then. */
	readonly lost: Promise<DeviceLost>;
	readonly maxTextureDimension: number;
	readonly blockAlignment: number;
	private readonly ctx: GlContext;
	private readonly presenter: Presenter;
	/** Made on the first mip chain and the first media upload: most projects need neither. */
	private mipTool: MipGenerator | undefined;
	private mediaTool: MediaUploader | undefined;

	protected constructor(
		canvas: HTMLCanvasElement,
		gl: WebGL2RenderingContext,
		timer: GlTimerFactory | undefined,
	) {
		const vertexArray = created(gl.createVertexArray(), "a WebGL vertex array");
		gl.disable(gl.BLEND);
		gl.disable(gl.DEPTH_TEST);
		gl.disable(gl.DITHER);
		gl.disable(gl.SCISSOR_TEST);
		gl.disable(gl.CULL_FACE);
		gl.disable(gl.STENCIL_TEST);
		this.ctx = {
			gl,
			canvas,
			vertexArray,
			samplers: new SamplerCache(gl),
			framebuffers: new Framebuffers(gl),
			parallelCompile: gl.getExtension("KHR_parallel_shader_compile") !== null,
			limits: {
				drawBuffers: Number(gl.getParameter(gl.MAX_DRAW_BUFFERS)),
				textureUnits: Number(gl.getParameter(gl.MAX_TEXTURE_IMAGE_UNITS)),
				uniformBindings: Number(gl.getParameter(gl.MAX_UNIFORM_BUFFER_BINDINGS)),
				uniformAlignment: Number(gl.getParameter(gl.UNIFORM_BUFFER_OFFSET_ALIGNMENT)),
			},
		};
		this.maxTextureDimension = Number(gl.getParameter(gl.MAX_TEXTURE_SIZE));
		this.blockAlignment = this.ctx.limits.uniformAlignment;
		this.presenter = new Presenter(gl);

		this.timer = timer?.(gl);

		let resolveLost: (lost: DeviceLost) => void = () => undefined;
		this.lost = new Promise((resolve) => {
			resolveLost = resolve;
		});
		// Restoring the context needs the lost event's default prevented; the
		// restored event then has nothing left to report, since `lost` has resolved.
		canvas.addEventListener("webglcontextlost", (event) => {
			event.preventDefault();
			resolveLost({ message: "The WebGL 2 context was lost.", reason: "unknown" });
		});

		this.emptyTexture = this.createTexture({
			width: 1,
			height: 1,
			format: MEDIA_FORMAT,
			levels: 1,
		});
	}

	/** Throws when WebGL 2 is missing, or when the device can't render into float textures. */
	static create(timer?: GlTimerFactory): WebGl2Backend {
		const canvas = document.createElement("canvas");
		const gl = canvas.getContext("webgl2", CONTEXT_ATTRIBUTES);
		if (!gl) throw new Error("This browser doesn't support WebGL 2.");
		if (!gl.getExtension("EXT_color_buffer_float")) {
			throw new Error(
				"This device can't render into float textures (EXT_color_buffer_float is missing), which WebGL 2 needs for projects.",
			);
		}
		// Only needed to filter 32-bit floats, which codegen never does; enabled where it exists.
		gl.getExtension("OES_texture_float_linear");
		return new WebGl2Backend(canvas, gl, timer);
	}

	createTexture({ width, height, format, levels }: TextureSpec): GlTexture {
		if (Math.max(width, height) > this.maxTextureDimension) {
			throw new Error(
				`A ${String(width)}×${String(height)} texture is larger than this device's ${String(this.maxTextureDimension)} pixel limit.`,
			);
		}
		const { gl } = this.ctx;
		const native = created(gl.createTexture(), "a WebGL texture");
		gl.bindTexture(gl.TEXTURE_2D, native);
		gl.texStorage2D(gl.TEXTURE_2D, levels, GL_FORMATS[format].internalFormat, width, height);
		const error = gl.getError();
		if (error !== gl.NO_ERROR) {
			gl.deleteTexture(native);
			throw new Error(
				`WebGL refused a ${String(width)}×${String(height)} ${format} texture (error 0x${error.toString(16)}).`,
			);
		}
		return this.wrap(native, { width, height, format, mipLevelCount: levels });
	}

	writeTexture(texture: Texture, data: ArrayBufferView) {
		const target = glTextureOf(texture);
		const { gl } = this.ctx;
		const { format, type } = GL_FORMATS[target.format];
		// A float upload takes a view of floats: the bytes are the texture's rows, four to a texel.
		const values = new Float32Array(data.buffer, data.byteOffset, data.byteLength / 4);
		gl.bindTexture(gl.TEXTURE_2D, target.native);
		gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, target.width, target.height, format, type, values);
	}

	/** Compile `program`; throws a `ProgramError` when it doesn't compile. */
	compileCompute(): Promise<ComputeShader> {
		return Promise.reject(
			new Error("WebGL 2 can't run compute passes; the project needs WebGPU."),
		);
	}

	/** Checks `program` against this device, without linking it (see `Shader.ready`). */
	prepare(program: ExportedShader, formats: readonly TextureFormat[]): Shader {
		return new GlShader(this.ctx, program, prepareShader(this.ctx, program, formats));
	}

	/** Whether `program` has a direct variant: its GLSL has one colour output to encode. */
	directable(program: ExportedShader): boolean {
		return directFragmentOf(program) !== undefined;
	}

	/**
	 * The direct variant of `shader`: its program with the fragment that encodes the
	 * canvas's colour for `options`. Resolves once it's linked, as `ready` links a shader.
	 */
	compileDirect(shader: Shader, options: PresentOptions): Promise<DirectShader> {
		return new Promise((resolve, reject) => {
			if (!(shader instanceof GlShader)) {
				reject(new Error("The shader isn't a WebGL 2 shader."));
				return;
			}
			const fragment = directFragmentOf(shader.program);
			if (fragment === undefined) {
				reject(
					new ProgramError(
						[
							{
								message:
									"The program has no single colour output to draw to a canvas.",
							},
						],
						shader.program.code ?? "",
					),
				);
				return;
			}
			const direct = new GlShader(
				this.ctx,
				shader.program,
				prepareShader(this.ctx, shader.program, []),
				fragment,
			);
			direct
				.ready()
				.then(() => {
					setEncoding(this.ctx.gl, direct.glProgram, options);
					resolve(new GlDirectShader(direct, options.colorSpace));
				})
				.catch(reject);
		});
	}

	instantiate(shader: Shader | ComputeShader): ProgramInstance | ComputeInstance {
		if (!(shader instanceof GlShader)) throw new Error("The shader isn't a WebGL 2 shader.");
		return new GlInstance(this.ctx, shader, this.emptyTexture);
	}

	createBlocks(): BlockStore {
		return new GlBlockStore(this.ctx.gl);
	}

	createSurface(canvas: HTMLCanvasElement): Surface {
		return new GlSurface(canvas);
	}

	createEncoder(timing?: FrameTiming): Encoder {
		if (timing !== undefined && !isGlFrameTiming(timing)) {
			throw new Error("The timing isn't a WebGL 2 timing.");
		}
		const mips = () => this.mipGenerator();
		return new GlEncoder(
			this.ctx,
			{
				get mips() {
					return mips();
				},
				presenter: this.presenter,
			},
			timing,
		);
	}

	submit(encoder: Encoder) {
		if (!(encoder instanceof GlEncoder))
			throw new Error("The encoder isn't a WebGL 2 encoder.");
		encoder.run();
	}

	/** Resolves once the work submitted so far has completed on the GPU. */
	done(): Promise<void> {
		const { gl } = this.ctx;
		const sync = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0);
		gl.flush();
		if (!sync) return Promise.resolve();
		return new Promise((resolve) => {
			const started = performance.now();
			const check = () => {
				const status = gl.clientWaitSync(sync, 0, 0);
				if (status === gl.TIMEOUT_EXPIRED && !gl.isContextLost()) {
					// Nested timers clamp to 4 ms, so a frame's end is seen late: a message is
					// posted instead, and only a long wait falls back to a timer.
					if (performance.now() - started < FAST_POLL_MS) soon(check);
					else setTimeout(check, SLOW_POLL_MS);
					return;
				}
				gl.deleteSync(sync);
				resolve();
			};
			check();
		});
	}

	/** The rgba8unorm pixels of `texture`, rows top down: WebGL's row 0 is the first row the programs drew. */
	readPixels(texture: Texture): Promise<Uint8ClampedArray<ArrayBuffer>> {
		return new Promise((resolve) => {
			const target = glTextureOf(texture);
			if (target.format !== "rgba8unorm") {
				throw new Error(`WebGL 2 reads back rgba8unorm textures, not ${target.format}.`);
			}
			const { gl, framebuffers } = this.ctx;
			const { width, height } = target;
			const pixels = new Uint8ClampedArray(width * height * 4);
			gl.bindFramebuffer(gl.READ_FRAMEBUFFER, framebuffers.of([target]));
			gl.readPixels(0, 0, width, height, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
			gl.bindFramebuffer(gl.READ_FRAMEBUFFER, null);
			resolve(pixels);
		});
	}

	/** The float pixels of `texture`, rows top down: WebGL's row 0 is the first row the programs drew. */
	readFloats(texture: Texture): Promise<Float32Array> {
		return new Promise((resolve) => {
			const target = glTextureOf(texture);
			if (target.format !== "rgba16float" && target.format !== "rgba32float") {
				throw new Error(`WebGL 2 reads float textures here, not ${target.format}.`);
			}
			const { gl, framebuffers } = this.ctx;
			const { width, height } = target;
			const pixels = new Float32Array(width * height * 4);
			gl.bindFramebuffer(gl.READ_FRAMEBUFFER, framebuffers.of([target]));
			gl.readPixels(0, 0, width, height, gl.RGBA, gl.FLOAT, pixels);
			gl.bindFramebuffer(gl.READ_FRAMEBUFFER, null);
			resolve(pixels);
		});
	}

	async checked<T>(work: () => Promise<T>): Promise<T> {
		const { gl } = this.ctx;
		takeGlErrors(gl);
		const result = await work();
		const errors = takeGlErrors(gl);
		if (errors.length > 0) throw new Error(`WebGL refused the work: ${errors.join(", ")}.`);
		return result;
	}

	uploadImage(bitmap: ImageBitmap): Promise<Texture> {
		return new Promise((resolve) => {
			resolve(this.wrapUpload(this.mediaUploader().image(bitmap)));
		});
	}

	uploadVideoFrame(
		frame: VideoFrame,
		quarterTurns: number,
		target?: Texture,
		mirror = false,
	): Texture {
		const reuse = target === undefined ? undefined : glTextureOf(target);
		const uploaded = this.mediaUploader().videoFrame(
			frame,
			quarterTurns,
			reuse && { texture: reuse.native, width: reuse.width, height: reuse.height },
			mirror,
		);
		if (reuse?.native === uploaded.texture) return reuse;
		return this.wrapUpload(uploaded);
	}

	destroy() {
		this.emptyTexture.destroy();
		this.ctx.framebuffers.destroy();
		this.ctx.samplers.destroy();
		this.presenter.destroy();
		this.mipTool?.destroy();
		this.mediaTool?.destroy();
		this.ctx.gl.deleteVertexArray(this.ctx.vertexArray);
	}

	private mipGenerator(): MipGenerator {
		this.mipTool ??= new MipGenerator(this.ctx.gl);
		return this.mipTool;
	}

	private mediaUploader(): MediaUploader {
		this.mediaTool ??= new MediaUploader(this.ctx.gl);
		return this.mediaTool;
	}

	private wrapUpload({ texture, width, height, bytes }: Uploaded): GlTexture {
		const format = bytes ? "rgba8unorm" : MEDIA_FORMAT;
		return this.wrap(texture, { width, height, format, mipLevelCount: 1 });
	}

	private wrap(native: WebGLTexture, info: GlTextureInfo): GlTexture {
		return new GlTexture(this.ctx.gl, native, info, (texture) => {
			this.ctx.framebuffers.forget(texture);
		});
	}
}

/** How long a frame's completion is polled as fast as a message allows, before the poll backs off. */
const FAST_POLL_MS = 8;
/** The interval a long wait is polled at. */
const SLOW_POLL_MS = 4;

function isGlFrameTiming(timing: FrameTiming): timing is GlFrameTiming {
	return "startQuery" in timing && typeof timing.startQuery === "function";
}
