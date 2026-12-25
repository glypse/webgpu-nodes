/**
 * The page the media tests decode on. Real frames come from a `VideoEncoder` and a `VideoDecoder` on
 * this page, then each renderer's backend uploads each frame, turned by every quarter turn, and reads
 * it back as linear floats. The two pictures are compared as 8-bit sRGB, the way a screen shows them.
 */
import { type Backend, MediaUploader, type Uploaded, WebGpuBackend } from "$player";

/** The largest step, per channel, between the two renderers' pictures of one upload. */
export type Step = { turns: number; max: number; differ: number; of: number };

/** The colour space a decoded frame reports, as the browser gives it (null where it's unspecified). */
export type ColourOf = {
	primaries: string | null;
	transfer: string | null;
	matrix: string | null;
	fullRange: boolean | null;
};

export type Comparison = {
	codec: string;
	format: string | null;
	colourSpace: ColourOf;
	frames: number;
	steps: Step[];
	/** Channels of the frame with alpha that aren't fully transparent, so the test knows alpha was there. */
	alphaNonzero: number;
	/** The largest step between the renderers across that frame's alpha and colour. */
	alphaMax: number;
};

/** What the frames show: a painted scene, or a grey ramp of every level from 0 to 255 across its width. */
export type Kind = "paint" | "ramp";

/** Draws a frame with gradients, a hard edge in every channel's colour, and a label, for chroma to show. */
function paint(
	ctx: OffscreenCanvasRenderingContext2D,
	width: number,
	height: number,
	index: number,
) {
	const gradient = ctx.createLinearGradient(0, 0, width, height);
	gradient.addColorStop(0, "#ff3010");
	gradient.addColorStop(0.5, "#20c040");
	gradient.addColorStop(1, "#2040ff");
	ctx.fillStyle = gradient;
	ctx.fillRect(0, 0, width, height);
	ctx.fillStyle = "#ffffff";
	ctx.fillRect((index * width) / 7, height / 4, width / 6, height / 2);
	ctx.fillStyle = "#ffe000";
	ctx.beginPath();
	ctx.arc(width * 0.75, height * 0.3, height / 5, 0, Math.PI * 2);
	ctx.fill();
	ctx.fillStyle = "#101010";
	ctx.font = `${String(Math.round(height / 8))}px sans-serif`;
	ctx.fillText(`frame ${String(index)}`, width * 0.05, height * 0.9);
}

/** Column `x` of `width` is grey level `x * 256 / width`: a 256-wide frame steps by one level a column. */
function ramp(ctx: OffscreenCanvasRenderingContext2D, width: number, height: number) {
	for (let x = 0; x < width; x++) {
		const level = Math.floor((x * 256) / width);
		ctx.fillStyle = `rgb(${String(level)}, ${String(level)}, ${String(level)})`;
		ctx.fillRect(x, 0, 1, height);
	}
}

function context2d(canvas: OffscreenCanvas): OffscreenCanvasRenderingContext2D {
	const ctx = canvas.getContext("2d");
	if (!ctx) throw new Error("no 2D context to draw a test frame with");
	return ctx;
}

/** Encodes `count` frames with `codec`, then decodes them: frames as a player would get them. */
async function decodedFrames(
	codec: string,
	width: number,
	height: number,
	count: number,
	kind: Kind,
): Promise<VideoFrame[]> {
	const support = await VideoEncoder.isConfigSupported({ codec, width, height });
	if (!support.supported) throw new Error(`${codec} can't be encoded in this browser`);
	const chunks: EncodedVideoChunk[] = [];
	let config: VideoDecoderConfig | undefined;
	const failures: Error[] = [];
	const encoder = new VideoEncoder({
		output: (chunk, metadata) => {
			if (metadata?.decoderConfig) config = metadata.decoderConfig;
			chunks.push(chunk);
		},
		error: (error) => {
			failures.push(error instanceof Error ? error : new Error(String(error)));
		},
	});
	encoder.configure({ codec, width, height, bitrate: 4_000_000, framerate: 30 });
	const canvas = new OffscreenCanvas(width, height);
	const ctx = context2d(canvas);
	for (let i = 0; i < count; i++) {
		if (kind === "ramp") ramp(ctx, width, height);
		else paint(ctx, width, height, i);
		const frame = new VideoFrame(canvas, { timestamp: i * 33_333 });
		encoder.encode(frame, { keyFrame: i === 0 });
		frame.close();
	}
	await encoder.flush();
	encoder.close();
	if (failures.length > 0) throw new Error(failures.map((f) => f.message).join("; "));
	if (!config) throw new Error(`${codec} produced no decoder configuration`);

	const frames: VideoFrame[] = [];
	const decoder = new VideoDecoder({
		output: (frame) => {
			frames.push(frame);
		},
		error: (error) => {
			failures.push(error instanceof Error ? error : new Error(String(error)));
		},
	});
	decoder.configure(config);
	for (const chunk of chunks) decoder.decode(chunk);
	await decoder.flush();
	decoder.close();
	if (failures.length > 0) throw new Error(failures.map((f) => f.message).join("; "));
	return frames;
}

/** A frame with alpha: a translucent red block over transparency, which no video codec carries. */
function alphaFrame(width: number, height: number): VideoFrame {
	const canvas = new OffscreenCanvas(width, height);
	const ctx = context2d(canvas);
	ctx.clearRect(0, 0, width, height);
	ctx.fillStyle = "rgba(255, 40, 20, 0.5)";
	ctx.fillRect(width / 8, height / 8, (width * 3) / 4, (height * 3) / 4);
	ctx.fillStyle = "rgba(20, 90, 255, 0.2)";
	ctx.fillRect(0, 0, width / 3, height / 3);
	return new VideoFrame(canvas, { timestamp: 0 });
}

/** The 8-bit sRGB value of a linear value, as a screen shows it. */
function srgb8(linear: number): number {
	const v = Math.min(1, Math.max(0, linear));
	const encoded = v <= 0.0031308 ? 12.92 * v : 1.055 * v ** (1 / 2.4) - 0.055;
	return Math.round(encoded * 255);
}

/** The steps between two readbacks, over colour channels in sRGB and over alpha as it is. */
function stepsOf(a: Float32Array, b: Float32Array): { max: number; differ: number; of: number } {
	let max = 0;
	let differ = 0;
	for (let i = 0; i < a.length; i++) {
		const channel = i % 4;
		const x = channel === 3 ? Math.round((a[i] ?? 0) * 255) : srgb8(a[i] ?? 0);
		const y = channel === 3 ? Math.round((b[i] ?? 0) * 255) : srgb8(b[i] ?? 0);
		const d = Math.abs(x - y);
		if (d > max) max = d;
		if (d > 0) differ += 1;
	}
	return { max, differ, of: a.length };
}

/** WebGL 2 as the renderer uses it: the media uploader on its own context, with a sampler left bound. */
type GlSide = { gl: WebGL2RenderingContext; uploader: MediaUploader };

function glSide(): GlSide {
	const gl = new OffscreenCanvas(1, 1).getContext("webgl2");
	if (!gl) throw new Error("this browser has no WebGL 2");
	// A draw of the renderer leaves a sampler bound to texture unit 0. Its min filter is the one a
	// linear sampler has, which wants mip levels a single-level texture doesn't have: the upload's
	// staging texture must still read as its pixels, through that sampler.
	const sampler = gl.createSampler();
	gl.samplerParameteri(sampler, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR);
	gl.samplerParameteri(sampler, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
	gl.bindSampler(0, sampler);
	return { gl, uploader: new MediaUploader(gl) };
}

/** The linear floats of a WebGL 2 texture, rows as the decode drew them. */
function glFloats(gl: WebGL2RenderingContext, out: Uploaded): Float32Array {
	const framebuffer = gl.createFramebuffer();
	gl.bindFramebuffer(gl.READ_FRAMEBUFFER, framebuffer);
	gl.framebufferTexture2D(
		gl.READ_FRAMEBUFFER,
		gl.COLOR_ATTACHMENT0,
		gl.TEXTURE_2D,
		out.texture,
		0,
	);
	const pixels = new Float32Array(out.width * out.height * 4);
	gl.readPixels(0, 0, out.width, out.height, gl.RGBA, gl.FLOAT, pixels);
	gl.bindFramebuffer(gl.READ_FRAMEBUFFER, null);
	gl.deleteFramebuffer(framebuffer);
	gl.deleteTexture(out.texture);
	return pixels;
}

/**
 * Uploads `frame` through both renderers at every quarter turn, and compares the pictures. Each upload
 * gets a clone of the frame, which is closed right after both uploads of it, before any readback: the
 * player closes its frames the same way.
 */
async function compareFrame(
	gl: GlSide,
	gpu: Backend,
	frame: VideoFrame,
): Promise<{ steps: Step[]; nonzero: number; max: number }> {
	const steps: Step[] = [];
	let nonzero = 0;
	let max = 0;
	for (let turns = 0; turns < 4; turns++) {
		const copy = frame.clone();
		const a = gl.uploader.videoFrame(copy, turns);
		const b = gpu.uploadVideoFrame(copy, turns);
		copy.close();
		const pa = glFloats(gl.gl, a);
		const pb = await gpu.readFloats(b);
		b.destroy();
		if (pa.length !== pb.length) throw new Error(`the sizes differ at ${String(turns)} turns`);
		const step = stepsOf(pa, pb);
		steps.push({ turns, ...step });
		if (step.max > max) max = step.max;
		for (let i = 3; i < pa.length; i += 4) if ((pa[i] ?? 0) > 0) nonzero += 1;
	}
	return { steps, nonzero, max };
}

let sides: { gl: GlSide; gpu: Backend } | undefined;

/** One WebGL 2 side and one WebGPU backend for the whole page, made on first use. */
async function renderers(): Promise<{ gl: GlSide; gpu: Backend }> {
	sides ??= { gl: glSide(), gpu: await WebGpuBackend.create() };
	return sides;
}

/**
 * Decodes `count` frames of `codec` at `width` by `height` (of `kind`), and compares every frame's
 * pictures across the two renderers at every quarter turn. Also compares a frame with alpha. Resolves
 * with what was compared.
 */
export async function compare(
	codec: string,
	width: number,
	height: number,
	count: number,
	kind: Kind,
): Promise<Comparison> {
	const { gl, gpu } = await renderers();
	const frames = await decodedFrames(codec, width, height, count, kind);
	const steps: Step[] = [];
	for (const frame of frames) {
		const result = await compareFrame(gl, gpu, frame);
		for (const step of result.steps) steps.push(step);
	}
	const alpha = alphaFrame(width, height);
	const alphaResult = await compareFrame(gl, gpu, alpha);
	const first = frames[0];
	const format = first?.format ?? null;
	const cs = first?.colorSpace;
	const colourSpace: ColourOf = {
		primaries: cs?.primaries ?? null,
		transfer: cs?.transfer ?? null,
		matrix: cs?.matrix ?? null,
		fullRange: cs?.fullRange ?? null,
	};
	for (const frame of frames) frame.close();
	alpha.close();
	return {
		codec,
		format,
		colourSpace,
		frames: frames.length,
		steps,
		alphaNonzero: alphaResult.nonzero,
		alphaMax: alphaResult.max,
	};
}

Object.assign(window, { compare });
