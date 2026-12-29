/// <reference types="@webgpu/types" />

import type { SamplerAddress, SamplerFilter, TextureFormat } from "$core";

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
	type StorageBuffer,
	type Surface,
	type Texture,
	type TextureSpec,
} from "../backend";
import type { ExportedCompute, ExportedShader } from "../exported";
import { GpuBlockStore } from "./blocks";
import { MediaDecoder } from "./decode";
import { DIRECT_ENTRY, directCode } from "./direct";
import { GpuEncoder } from "./encoder";
import type { GpuFrameTiming } from "./gpu-timer";
import { MipGenerator } from "./mips";
import { Presenter } from "./present";
import {
	GpuComputeInstance,
	GpuComputeShader,
	GpuDirectShader,
	GpuInstance,
	GpuShader,
} from "./program";
import { GpuSurface } from "./surface";
import { GpuTexture, nativeOf } from "./texture";

const ADDRESS_MODES: Record<SamplerAddress, GPUAddressMode> = {
	clamp: "clamp-to-edge",
	repeat: "repeat",
	mirror: "mirror-repeat",
};

const REQUESTED_LIMITS = [
	"maxTextureDimension2D",
	"maxStorageTexturesPerShaderStage",
	"maxStorageBuffersPerShaderStage",
	"maxComputeInvocationsPerWorkgroup",
	"maxComputeWorkgroupSizeX",
	"maxComputeWorkgroupSizeY",
	"maxComputeWorkgroupSizeZ",
	"maxComputeWorkgroupStorageSize",
] as const satisfies readonly (keyof GPUSupportedLimits)[];

/** The format media is decoded into, as `MediaDecoder` draws it. */
const MEDIA_FORMAT: TextureFormat = "rgba16float";

/** Makes a device's frame timer, or none when the device can't time frames. */
export type GpuTimerFactory = (device: GPUDevice) => FrameTimer | undefined;

/** The `Backend` on WebGPU: one device, its pipelines and its textures. */
/** A program's WGSL: an export made without WebGPU has none, and its WebGPU backend isn't bundled. */
function wgslOf(program: { code?: string }): string {
	if (program.code === undefined) {
		throw new Error("The program has no WGSL: its export was made without WebGPU.");
	}
	return program.code;
}

export class WebGpuBackend implements Backend {
	onError: (message: string) => void = () => undefined;
	/** Times the passes of frames, when a timer was made for the device. */
	readonly timer: FrameTimer | undefined;
	readonly emptyTexture: GpuTexture;
	private presenter: Presenter;
	private mips: MipGenerator;
	private decoder: MediaDecoder;
	private samplers = new Map<string, GPUSampler>();
	private fills = new Map<number, GPUBuffer>();

	protected constructor(
		readonly device: GPUDevice,
		timer: GpuTimerFactory | undefined,
	) {
		device.addEventListener("uncapturederror", (event) => {
			this.onError(event.error.message);
		});
		this.timer = timer?.(device);
		this.presenter = new Presenter(device);
		this.mips = new MipGenerator(device);
		this.decoder = new MediaDecoder(device);
		this.emptyTexture = new GpuTexture(
			device.createTexture({
				size: { width: 1, height: 1 },
				format: MEDIA_FORMAT,
				usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST,
			}),
			{ width: 1, height: 1, format: MEDIA_FORMAT, mipLevelCount: 1 },
		);
	}

	/** Request a device; throws when WebGPU isn't available. */
	static async create(timer?: GpuTimerFactory): Promise<WebGpuBackend> {
		if (!("gpu" in navigator)) throw new Error("This browser doesn't support WebGPU.");
		const adapter = await navigator.gpu.requestAdapter();
		if (!adapter) throw new Error("No WebGPU adapter is available.");
		const timestamps = adapter.features.has("timestamp-query");
		// Limits that sizes, storage textures and compute passes are bound by are
		// asked for as far as the adapter goes, not left at the defaults.
		const requiredLimits: Record<string, number> = {};
		for (const name of REQUESTED_LIMITS) requiredLimits[name] = adapter.limits[name];
		return new WebGpuBackend(
			await adapter.requestDevice({
				requiredFeatures: timestamps ? ["timestamp-query"] : [],
				requiredLimits,
			}),
			timer,
		);
	}

	get maxTextureDimension(): number {
		return this.device.limits.maxTextureDimension2D;
	}

	get blockAlignment(): number {
		return this.device.limits.minUniformBufferOffsetAlignment;
	}

	createBlocks(): BlockStore {
		return new GpuBlockStore(this.device);
	}

	/** Resolves when the device is lost (e.g. a driver reset). */
	get lost(): Promise<DeviceLost> {
		return this.device.lost;
	}

	createTexture({ width, height, format, levels, copySource, storage }: TextureSpec): Texture {
		const native = this.device.createTexture({
			size: { width, height },
			format,
			mipLevelCount: levels,
			usage:
				GPUTextureUsage.RENDER_ATTACHMENT |
				GPUTextureUsage.TEXTURE_BINDING |
				GPUTextureUsage.COPY_DST |
				(copySource ? GPUTextureUsage.COPY_SRC : 0) |
				(storage ? GPUTextureUsage.STORAGE_BINDING : 0),
		});
		return new GpuTexture(native, { width, height, format, mipLevelCount: levels });
	}

	createBuffer(size: number): StorageBuffer {
		return this.device.createBuffer({
			size,
			usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST | GPUBufferUsage.COPY_SRC,
		});
	}

	writeBuffer(buffer: StorageBuffer, data: ArrayBufferView) {
		// `createBuffer` made it a `GPUBuffer`.
		this.device.queue.writeBuffer(
			buffer as GPUBuffer,
			0,
			data.buffer,
			data.byteOffset,
			data.byteLength,
		);
	}

	writeTexture(texture: Texture, data: ArrayBufferView) {
		this.device.queue.writeTexture(
			{ texture: nativeOf(texture) },
			data,
			{ bytesPerRow: data.byteLength / texture.height, rowsPerImage: texture.height },
			{ width: texture.width, height: texture.height },
		);
	}

	private sampler(filter: SamplerFilter, address: SamplerAddress): GPUSampler {
		const key = `${filter}|${address}`;
		let sampler = this.samplers.get(key);
		if (!sampler) {
			const mode = ADDRESS_MODES[address];
			sampler = this.device.createSampler({
				magFilter: filter,
				minFilter: filter,
				mipmapFilter: filter,
				addressModeU: mode,
				addressModeV: mode,
			});
			this.samplers.set(key, sampler);
		}
		return sampler;
	}

	prepare(program: ExportedShader, formats: readonly TextureFormat[]): Shader {
		wgslOf(program);
		const layout = this.bindGroupLayout(program, GPUShaderStage.FRAGMENT);
		return new GpuShader(program, layout, () => this.link(program, formats, layout));
	}

	/** Makes `program`'s pipeline; a failure is a `ProgramError`. */
	private async link(
		program: ExportedShader,
		formats: readonly TextureFormat[],
		layout: GPUBindGroupLayout,
	): Promise<GPURenderPipeline> {
		const code = wgslOf(program);
		const module = this.device.createShaderModule({ code });
		try {
			return await this.device.createRenderPipelineAsync({
				layout: this.device.createPipelineLayout({ bindGroupLayouts: [layout] }),
				vertex: { module, entryPoint: program.vertexEntry },
				fragment: {
					module,
					entryPoint: program.fragmentEntry,
					targets: formats.map((format) => ({ format })),
				},
			});
		} catch (error) {
			throw await programErrorOf(module, code, error);
		}
	}

	directable(program: ExportedShader): boolean {
		return directCode(program) !== undefined;
	}

	/**
	 * The direct variant of `shader`: a pipeline drawing its colour into a canvas,
	 * encoded as `options` says. Shares the shader's layout, so its bind groups serve both.
	 */
	async compileDirect(shader: Shader, options: PresentOptions): Promise<DirectShader> {
		if (!(shader instanceof GpuShader)) throw new Error("The shader isn't a WebGPU shader.");
		const { program } = shader;
		const code = directCode(program);
		if (code === undefined) {
			throw new ProgramError(
				[{ message: "The program has no single colour output to draw to a canvas." }],
				program.code ?? "",
			);
		}
		const module = this.device.createShaderModule({ code });
		try {
			const pipeline = await this.device.createRenderPipelineAsync({
				layout: this.device.createPipelineLayout({ bindGroupLayouts: [shader.layout] }),
				vertex: { module, entryPoint: program.vertexEntry },
				fragment: {
					module,
					entryPoint: DIRECT_ENTRY,
					targets: [{ format: navigator.gpu.getPreferredCanvasFormat() }],
					constants: {
						present_display_p3: options.colorSpace === "display-p3" ? 1 : 0,
						present_premultiply: options.premultiply ? 1 : 0,
					},
				},
			});
			return new GpuDirectShader(pipeline);
		} catch (error) {
			throw await programErrorOf(module, code, error);
		}
	}

	/** Compile a compute `program`; throws a `ProgramError` when it doesn't compile. */
	async compileCompute(program: ExportedCompute): Promise<ComputeShader> {
		const code = wgslOf(program);
		const module = this.device.createShaderModule({ code });
		try {
			const layout = this.bindGroupLayout(program, GPUShaderStage.COMPUTE);
			const pipeline = await this.device.createComputePipelineAsync({
				layout: this.device.createPipelineLayout({ bindGroupLayouts: [layout] }),
				compute: { module, entryPoint: program.entry },
			});
			return new GpuComputeShader(program, pipeline, layout);
		} catch (error) {
			throw await programErrorOf(module, code, error);
		}
	}

	/** The layout of what `program` reads and writes: its frame and uniform blocks, textures, samplers and storage. */
	private bindGroupLayout(
		program: ExportedShader | ExportedCompute,
		visibility: GPUShaderStageFlags,
	): GPUBindGroupLayout {
		const storage = "storage" in program ? program.storage : [];
		return this.device.createBindGroupLayout({
			entries: [
				// A draw reads its own slot of these, as a pass may be drawn many times a frame.
				{
					binding: program.frame.binding,
					visibility,
					buffer: {
						type: "uniform",
						hasDynamicOffset: true,
						minBindingSize: program.frame.size,
					},
				},
				{ binding: program.uniforms.binding, visibility, buffer: { type: "uniform" } },
				{
					binding: program.frameValues.binding,
					visibility,
					buffer: {
						type: "uniform",
						hasDynamicOffset: true,
						minBindingSize: program.frameValues.size,
					},
				},
				...program.textures.map((t) => ({
					binding: t.binding,
					visibility,
					texture: { sampleType: t.sampleType },
				})),
				...program.samplers.map((s) => ({
					binding: s.binding,
					visibility,
					sampler: { type: "filtering" as const },
				})),
				...(program.buffers ?? []).map((b) => ({
					binding: b.binding,
					visibility,
					buffer: {
						type: b.write ? ("storage" as const) : ("read-only-storage" as const),
					},
				})),
				...storage.map((s) => ({
					binding: s.binding,
					visibility,
					storageTexture: {
						access: "write-only" as const,
						format: s.format,
						viewDimension: "2d" as const,
					},
				})),
			],
		});
	}

	instantiate(shader: Shader | ComputeShader): ProgramInstance | ComputeInstance {
		const samplers = shader.program.samplers.map((s) => this.sampler(s.filter, s.address));
		if (shader instanceof GpuComputeShader) {
			return new GpuComputeInstance(this.device, shader, this.emptyTexture.native, samplers);
		}
		if (shader instanceof GpuShader) {
			return new GpuInstance(this.device, shader, this.emptyTexture.native, samplers);
		}
		throw new Error("The shader isn't a WebGPU shader.");
	}

	createSurface(canvas: HTMLCanvasElement): Surface {
		return new GpuSurface(this.device, canvas);
	}

	createEncoder(timing?: FrameTiming): Encoder {
		if (timing !== undefined && !isGpuFrameTiming(timing)) {
			throw new Error("The timing isn't a WebGPU timing.");
		}
		return new GpuEncoder(
			this.device,
			{ presenter: this.presenter, mips: this.mips, fills: this.fills },
			timing,
		);
	}

	submit(encoder: Encoder) {
		if (!(encoder instanceof GpuEncoder))
			throw new Error("The encoder isn't a WebGPU encoder.");
		try {
			encoder.writeUploads(this.device.queue);
			this.device.queue.submit([encoder.native.finish()]);
		} finally {
			encoder.releaseUploads();
		}
	}

	done(): Promise<void> {
		return this.device.queue.onSubmittedWorkDone();
	}

	async readPixels(texture: Texture): Promise<Uint8ClampedArray<ArrayBuffer>> {
		const { width, height } = texture;
		// Rows of a texture-to-buffer copy are padded to 256 bytes.
		const bytesPerRow = Math.ceil((width * 4) / 256) * 256;
		const buffer = this.device.createBuffer({
			size: bytesPerRow * height,
			usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
		});
		try {
			const encoder = this.device.createCommandEncoder();
			encoder.copyTextureToBuffer(
				{ texture: nativeOf(texture) },
				{ buffer, bytesPerRow },
				{ width, height },
			);
			this.device.queue.submit([encoder.finish()]);
			await buffer.mapAsync(GPUMapMode.READ);
			const padded = new Uint8Array(buffer.getMappedRange());
			const pixels = new Uint8ClampedArray(width * height * 4);
			for (let row = 0; row < height; row++) {
				pixels.set(
					padded.subarray(row * bytesPerRow, row * bytesPerRow + width * 4),
					row * width * 4,
				);
			}
			return pixels;
		} finally {
			buffer.destroy();
		}
	}

	async readFloats(texture: Texture): Promise<Float32Array> {
		const { width, height, format } = texture;
		// An 8-bit image's bytes, which its sRGB view reads as linear.
		const decoded =
			format === "rgba8unorm" && asGpuTexture(texture).info.viewFormat !== undefined;
		const texelBytes = format === "rgba32float" ? 16 : decoded ? 4 : 8;
		if (!decoded && format !== "rgba32float" && format !== "rgba16float") {
			throw new Error(`readFloats needs a float texture, not ${format}.`);
		}
		// Rows of a texture-to-buffer copy are padded to 256 bytes.
		const bytesPerRow = Math.ceil((width * texelBytes) / 256) * 256;
		const buffer = this.device.createBuffer({
			size: bytesPerRow * height,
			usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
		});
		try {
			const encoder = this.device.createCommandEncoder();
			encoder.copyTextureToBuffer(
				{ texture: nativeOf(texture) },
				{ buffer, bytesPerRow },
				{ width, height },
			);
			this.device.queue.submit([encoder.finish()]);
			await buffer.mapAsync(GPUMapMode.READ);
			const data = new Float32Array(width * height * 4);
			const rowLength = width * 4;
			if (decoded) {
				const bytes = new Uint8Array(buffer.getMappedRange());
				for (let y = 0; y < height; y++) {
					for (let i = 0; i < rowLength; i++) {
						const value = (bytes[y * bytesPerRow + i] ?? 0) / 255;
						data[y * rowLength + i] = i % 4 === 3 ? value : srgbToLinear(value);
					}
				}
			} else if (format === "rgba32float") {
				const floats = new Float32Array(buffer.getMappedRange());
				for (let y = 0; y < height; y++) {
					data.set(
						floats.subarray((y * bytesPerRow) / 4, (y * bytesPerRow) / 4 + rowLength),
						y * rowLength,
					);
				}
			} else {
				const halves = new Uint16Array(buffer.getMappedRange());
				for (let y = 0; y < height; y++) {
					for (let i = 0; i < rowLength; i++) {
						data[y * rowLength + i] = halfToNumber(
							halves[(y * bytesPerRow) / 2 + i] ?? 0,
						);
					}
				}
			}
			return data;
		} finally {
			buffer.destroy();
		}
	}

	async checked<T>(work: () => Promise<T>): Promise<T> {
		this.device.pushErrorScope("validation");
		let outcome: { value: T } | { error: unknown };
		try {
			outcome = { value: await work() };
		} catch (error) {
			outcome = { error };
		}
		const refused = await this.device.popErrorScope();
		if ("error" in outcome) throw outcome.error;
		if (refused) throw new Error(refused.message);
		return outcome.value;
	}

	/** Upload an image, throwing if the GPU refuses it. */
	async uploadImage(bitmap: ImageBitmap, plain: boolean): Promise<Texture> {
		this.device.pushErrorScope("out-of-memory");
		this.device.pushErrorScope("validation");
		const texture = this.decoder.uploadImage(bitmap, plain);
		const refused = (await this.device.popErrorScope()) ?? (await this.device.popErrorScope());
		if (refused) {
			texture.destroy();
			throw new Error(refused.message);
		}
		return texture;
	}

	uploadVideoFrame(
		frame: VideoFrame,
		quarterTurns: number,
		target?: Texture,
		mirror = false,
	): Texture {
		return this.decoder.uploadFrame(
			frame,
			quarterTurns,
			target === undefined ? undefined : asGpuTexture(target),
			mirror,
		);
	}

	destroy() {
		this.emptyTexture.destroy();
		this.decoder.destroy();
		this.device.destroy();
	}
}

function asGpuTexture(texture: Texture): GpuTexture {
	if (!(texture instanceof GpuTexture)) throw new Error("The texture isn't a WebGPU texture.");
	return texture;
}

/** The linear value of an sRGB-encoded one. */
function srgbToLinear(value: number): number {
	return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
}

/** The value of an IEEE 754 half float, given its bits. */
function halfToNumber(half: number): number {
	const sign = half & 0x8000 ? -1 : 1;
	const exponent = (half >> 10) & 31;
	const mantissa = half & 1023;
	if (exponent === 0) return sign * mantissa * 2 ** -24;
	if (exponent === 31) return mantissa === 0 ? sign * Infinity : NaN;
	return sign * (1 + mantissa / 1024) * 2 ** (exponent - 15);
}

function isGpuFrameTiming(timing: FrameTiming): timing is GpuFrameTiming {
	return "pass" in timing && typeof timing.pass === "function";
}

/**
 * The error a failed pipeline makes: the shader module's own error messages, with their lines, when
 * it has any, else the pipeline's message. Asked for only after a pipeline fails.
 */
async function programErrorOf(
	module: GPUShaderModule,
	code: string,
	error: unknown,
): Promise<ProgramError> {
	const info = await module.getCompilationInfo();
	const errors = info.messages.filter((m) => m.type === "error");
	if (errors.length > 0) {
		return new ProgramError(
			errors.map((m) => ({
				message: m.message,
				...(m.lineNum > 0 ? { line: m.lineNum, column: m.linePos } : {}),
			})),
			code,
		);
	}
	const message = error instanceof Error ? error.message : String(error);
	return new ProgramError([{ message }], code);
}
