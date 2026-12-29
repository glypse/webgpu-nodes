import type { ColorSpace, TextureFormat } from "$core";

import type { ExportedCompute, ExportedShader } from "./exported";

/**
 * What the renderer asks of a graphics API. The shared runtime (plan walk,
 * loops, slots, the texture pool, simulation state) only sees these
 * interfaces; each backend makes its own objects behind them.
 */

/** Why a device was lost. */
export type DeviceLost = { message: string; reason: "unknown" | "destroyed" };

/** A texture a backend made. Shared code reads its size and format only. */
export type Texture = {
	readonly width: number;
	readonly height: number;
	readonly format: TextureFormat;
	readonly mipLevelCount: number;
	destroy(): void;
};

export type TextureSpec = {
	width: number;
	height: number;
	format: TextureFormat;
	/** Mip levels, the first of which programs draw. */
	levels: number;
	/** Whether the pixels are read back with `Backend.readPixels`. */
	copySource?: boolean;
	/** Whether a compute pass writes it, as a storage texture. */
	storage?: boolean;
};

/** A canvas presented into, whose size the caller sets. */
export type Surface = {
	/** Present in `colorSpace` from now on; the canvas' colour space is set by the caller. */
	configure(colorSpace: ColorSpace): void;
	destroy(): void;
};

/** A pass ready to be encoded: what it draws into, and what it needs to draw. */
export type Draw = {
	readonly targets: readonly Texture[];
};

/** A compute pass ready to be encoded: its workgroups, and what it needs to run. */
export type Dispatch = {
	readonly groups: readonly [number, number];
};

/** A render program compiled by a backend, from which its instances are made. */
export type Shader = {
	readonly kind: "render";
	readonly program: ExportedShader;
	/** Whether the program is linked, so its draws can be recorded now. */
	linked(): boolean;
	/**
	 * Links the program, once: resolves when its draws can be recorded. A failure
	 * is a `ProgramError`, as the program's own source lines show it.
	 */
	ready(): Promise<void>;
};

/**
 * A render program's variant that draws straight into a surface, encoded as the
 * `PresentOptions` it was compiled for. Its instances draw with it, sharing their blocks.
 */
export type DirectShader = {
	readonly kind: "direct";
};

/** A compute program compiled by a backend, from which its instances are made. */
export type ComputeShader = {
	readonly kind: "compute";
	readonly program: ExportedCompute;
};

/**
 * The buffer an encode's frame and frame value blocks are in: the same one for
 * every draw of a plan. A backend makes its own (`Backend.createBlocks`), and
 * `Encoder.upload` writes its bytes. `size` is what it holds. An encode that
 * reserves one calls `release` once it's submitted, or once it has nothing to
 * submit: until then the backend keeps the buffer, even when a later encode of
 * the plan has made a larger one.
 */
export type BlockBuffer = { readonly size: number; release(): void };

/**
 * The blocks of a compiled plan's encodes, in one buffer. An encode reserves
 * the size its frame needs before it records its draws, which bind the buffer
 * at the offsets the core gave them.
 */
export type BlockStore = {
	/** The buffer for an encode of `size` bytes, made larger or smaller when it doesn't suit. */
	reserve(size: number): BlockBuffer;
	destroy(): void;
};

/**
 * The blocks and bindings one program draws with. Its draws bind their frame and
 * frame value blocks at the offsets the core gave them, in the encode's block buffer.
 */
export type ProgramInstance = ProgramBlocks & {
	readonly kind: "render";
	/**
	 * Record a draw into `targets`, reading `textures` in the order of the
	 * program's textures. `frame` and `values` are the byte offsets of its blocks in `blocks`.
	 */
	record(
		targets: readonly Texture[],
		textures: readonly Texture[],
		blocks: BlockBuffer,
		frame: number,
		values: number,
		buffers?: readonly StorageBuffer[],
	): Draw;
	/**
	 * Record a draw straight into a surface with `direct`, a variant of this
	 * instance's shader. `frame` and `values` are as for `record`.
	 */
	recordDirect(
		direct: DirectShader,
		textures: readonly Texture[],
		blocks: BlockBuffer,
		frame: number,
		values: number,
		buffers?: readonly StorageBuffer[],
	): Draw;
};

/** A buffer compute programs write and programs read. */
export type StorageBuffer = { destroy(): void };

/** A compute program's instance: as a `ProgramInstance`, dispatched rather than drawn. */
export type ComputeInstance = ProgramBlocks & {
	readonly kind: "compute";
	/**
	 * Record a dispatch of `groups` workgroups, writing `storage` textures and
	 * reading `textures` in the order of the program's textures.
	 */
	record(
		storage: readonly Texture[],
		textures: readonly Texture[],
		groups: readonly [number, number],
		blocks: BlockBuffer,
		frame: number,
		values: number,
		buffers?: readonly StorageBuffer[],
	): Dispatch;
};

/** What a program's instance holds for its draws: its uniform block. */
type ProgramBlocks = {
	/** Write the uniform block, all of it. */
	writeUniforms(data: ArrayBufferView): void;
	destroy(): void;
};

export type PresentOptions = {
	colorSpace: ColorSpace;
	/** Whether a transparent colour is premultiplied, as a canvas expects. */
	premultiply: boolean;
};

/**
 * Commands for one frame, recorded in order and then submitted. Draws are
 * recorded with the backend's own encoder, so the calls are the only thing
 * the shared code knows about it.
 */
export type Encoder = {
	/**
	 * Record a pass. `first` and `last` mark the frame's first and last draws,
	 * which a frame timing spans.
	 */
	draw(draw: Draw, first: boolean, last: boolean): void;
	/** Record a compute pass. */
	dispatch(dispatch: Dispatch): void;
	/** Set every four-byte word of `buffer` to `value`, or clear a texture to transparent black. */
	fill?(buffer: StorageBuffer, value: number): void;
	/** Copy the first `size` bytes of `source` into `target`. */
	copy?(source: StorageBuffer, target: StorageBuffer, size: number): void;
	/** Fill the mip levels after the first of `texture`, each from the one before. */
	generateMips(texture: Texture): void;
	/** Draw `source` into `target`, both the same size, encoded for presentation. */
	present(source: Texture, target: Texture | Surface, options: PresentOptions): void;
	/**
	 * Record a draw straight into `surface`, whose `draw` was recorded with a
	 * direct variant. `first` and `last` are as for `draw`.
	 */
	drawSurface(draw: Draw, surface: Surface, first: boolean, last: boolean): void;
	/**
	 * Write `bytes` at the start of `blocks` when the encoder is submitted, before its
	 * commands run. `bytes` is taken as it is: the caller must not change it after.
	 */
	upload(blocks: BlockBuffer, bytes: Uint8Array): void;
	/** Give back what the encoder holds (the blocks its uploads wait for) when it won't be submitted. */
	discard(): void;
};

/** Times a frame's passes on the GPU, where the backend can. */
export type FrameTiming = {
	/** Resolves with the GPU time of the frame's passes in seconds, if they were timed. */
	end(): Promise<number | undefined>;
};

export type FrameTimer = {
	/** Start timing a frame; undefined while too many frames are being timed. */
	begin(): FrameTiming | undefined;
};

/**
 * A failed compile. `code` is the program's source, which the diagnostics
 * refer to.
 */
export class ProgramError extends Error {
	constructor(
		readonly diagnostics: readonly ProgramDiagnostic[],
		readonly code: string,
	) {
		super(diagnostics.map((d) => d.message).join("\n"));
		this.name = "ProgramError";
	}
}

export type ProgramDiagnostic = {
	message: string;
	/** 1-based line and column in the program's code, when known. */
	line?: number;
	column?: number;
};

export type Backend = {
	/** Told what the GPU refused that nothing else was watching for. */
	onError: (message: string) => void;
	readonly maxTextureDimension: number;
	/** The alignment of a dynamic offset into a uniform buffer: the blocks start on it. */
	readonly blockAlignment: number;
	/** A transparent 1×1 texture, read where there's nothing to read. */
	readonly emptyTexture: Texture;
	/** Resolves when the device is lost; a new backend is needed then. */
	readonly lost: Promise<DeviceLost>;
	readonly timer: FrameTimer | undefined;

	createTexture(spec: TextureSpec): Texture;
	/** A storage buffer of `size` bytes, on a backend with compute. */
	createBuffer?(size: number): StorageBuffer;
	/** Writes `data` over the start of `buffer`. */
	writeBuffer?(buffer: StorageBuffer, data: ArrayBufferView): void;
	/**
	 * Prepares `program`, drawing into textures of `formats`: its layout, without
	 * linking it (see `Shader.ready`). Throws a `ProgramError` for a program the
	 * backend can't draw at all.
	 */
	prepare(program: ExportedShader, formats: readonly TextureFormat[]): Shader;
	/** Compile a compute `program`; throws a `ProgramError`. Backends without compute throw. */
	compileCompute(program: ExportedCompute): Promise<ComputeShader>;
	instantiate(shader: Shader | ComputeShader): ProgramInstance | ComputeInstance;
	/** Whether `program` has a direct variant, which `compileDirect` can make of its shader. */
	directable(program: ExportedShader): boolean;
	/**
	 * Compile `shader`'s direct variant, drawing into a surface encoded as `options`
	 * says; throws a `ProgramError`. Only for a shader `directable` accepts.
	 */
	compileDirect(shader: Shader, options: PresentOptions): Promise<DirectShader>;
	/** The block buffer of one compiled plan's encodes. */
	createBlocks(): BlockStore;
	createSurface(canvas: HTMLCanvasElement): Surface;
	createEncoder(timing?: FrameTiming): Encoder;
	submit(encoder: Encoder): void;
	/** Resolves once submitted work is done. */
	done(): Promise<void>;
	/**
	 * The straight-alpha RGBA8 pixels of `texture`, rows top down, after the
	 * work that drew it is submitted. The texture must be made with `copySource`.
	 */
	readPixels(texture: Texture): Promise<Uint8ClampedArray<ArrayBuffer>>;
	/**
	 * Writes `data` over the first level of `texture`: its rows of width texels,
	 * tightly packed in the texture's format (four bytes a texel for r32float).
	 */
	writeTexture(texture: Texture, data: ArrayBufferView): void;
	/**
	 * The linear RGBA values of a float texture (`rgba16float` or `rgba32float`),
	 * rows top down, after the work that drew it is submitted. The texture must
	 * be made with `copySource`.
	 */
	readFloats(texture: Texture): Promise<Float32Array>;
	/**
	 * Runs `work` and throws what the backend refused while it ran. WebGL 2
	 * reads its error flag, which stalls the pipeline, so the editor doesn't use it.
	 */
	checked<T>(work: () => Promise<T>): Promise<T>;
	/**
	 * A texture of an image that draws read as linear. With `plain` (8 bits a channel, sRGB: see
	 * `isPlainSrgb8`) it keeps the bytes, four a texel, and the GPU decodes them as it samples;
	 * otherwise WebGPU decodes it into half floats, which keep a wider gamut and more bits. WebGL 2
	 * has only 8 bits a channel of any image, so it always keeps the bytes.
	 * Throws when the GPU refuses it.
	 */
	uploadImage(bitmap: ImageBitmap, plain: boolean): Promise<Texture>;
	/**
	 * A linear texture of a video frame turned `quarterTurns` clockwise, then flipped horizontally
	 * when `mirror` is set, reusing `target` when it's the right size.
	 */
	uploadVideoFrame(
		frame: VideoFrame,
		quarterTurns: number,
		target?: Texture,
		mirror?: boolean,
	): Texture;
	destroy(): void;
};
