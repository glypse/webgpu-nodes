import { GpuTexture } from "./texture";

/** The format media is decoded into: what programs draw, linear and straight-alpha. */
const MEDIA_FORMAT: GPUTextureFormat = "rgba16float";

/** The format an 8-bit image is kept in, and the view of it that decodes sRGB as programs sample. */
const BYTES_FORMAT = "rgba8unorm";
const DECODED_VIEW_FORMAT: GPUTextureFormat = "rgba8unorm-srgb";

/** Turns sRGB-encoded values linear, sign preserving so extended-range ones stay outside [0, 1]. */
const DECODE_COMMON_WGSL = `
fn linear(c: vec3f) -> vec3f {
	let a = abs(c);
	return sign(c) * select(pow((a + 0.055) / 1.055, vec3f(2.4)), a / 12.92, a <= vec3f(0.04045));
}

struct DecodeVarying {
	@builtin(position) position: vec4f,
	@location(0) uv: vec2f,
};

@vertex
fn decode_vertex(@builtin(vertex_index) index: u32) -> DecodeVarying {
	let corner = vec2f(f32(index & 1u) * 4.0 - 1.0, f32(index >> 1u) * 4.0 - 1.0);
	return DecodeVarying(vec4f(corner, 0.0, 1.0), vec2f(corner.x + 1.0, 1.0 - corner.y) * 0.5);
}
`;

/** Reads an sRGB-encoded copy, rotating a video frame upright by quarter turns and flipping the result horizontally when `mirror` is 1. */
const DECODE_COPY_WGSL = `${DECODE_COMMON_WGSL}
override quarter_turns: u32 = 0u;
override mirror: u32 = 0u;

@group(0) @binding(0) var source: texture_2d<f32>;

@fragment
fn decode_fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
	var d = vec2u(position.xy);
	let size = textureDimensions(source);
	if mirror == 1u {
		d.x = select(size.x, size.y, (quarter_turns & 1u) == 1u) - 1u - d.x;
	}
	var s = d;
	switch quarter_turns {
		case 1u: { s = vec2u(d.y, size.y - 1u - d.x); }
		case 2u: { s = vec2u(size.x - 1u - d.x, size.y - 1u - d.y); }
		case 3u: { s = vec2u(size.x - 1u - d.y, d.x); }
		default: {}
	}
	let color = textureLoad(source, s, 0);
	return vec4f(linear(color.rgb), color.a);
}
`;

/** Reads a video frame itself, rotating it upright by quarter turns and flipping the result horizontally when `mirror` is 1. */
const DECODE_FRAME_WGSL = `${DECODE_COMMON_WGSL}
override quarter_turns: u32 = 0u;
override mirror: u32 = 0u;

@group(0) @binding(0) var source: texture_external;
@group(0) @binding(1) var source_sampler: sampler;

@fragment
fn decode_fragment(@location(0) target_uv: vec2f) -> @location(0) vec4f {
	var uv = target_uv;
	if mirror == 1u {
		uv.x = 1.0 - uv.x;
	}
	switch quarter_turns {
		case 1u: { uv = vec2f(uv.y, 1.0 - uv.x); }
		case 2u: { uv = 1.0 - uv; }
		case 3u: { uv = vec2f(1.0 - uv.y, uv.x); }
		default: {}
	}
	let color = textureSampleBaseClampToEdge(source, source_sampler, uv);
	return vec4f(linear(color.rgb), color.a);
}
`;

/** A way of decoding: its shader, the layout of what it reads, a pipeline per rotation and mirroring. */
type Decoder = {
	module: GPUShaderModule;
	layout: GPUBindGroupLayout;
	pipelines: Map<number, GPURenderPipeline>;
};

/**
 * Decodes images and video frames into linear textures, drawing them through
 * a shader that turns sRGB linear and rotates them by quarter turns.
 */
export class MediaDecoder {
	private copyDecoder: Decoder;
	private frameDecoder: Decoder;
	private frameSampler: GPUSampler;
	/** The staging texture video frames are copied into, kept while its size holds. */
	private videoStaging: GPUTexture | undefined;

	constructor(private device: GPUDevice) {
		const visibility = GPUShaderStage.FRAGMENT;
		this.copyDecoder = {
			module: device.createShaderModule({ code: DECODE_COPY_WGSL }),
			layout: device.createBindGroupLayout({
				entries: [
					{ binding: 0, visibility, texture: { sampleType: "unfilterable-float" } },
				],
			}),
			pipelines: new Map(),
		};
		this.frameDecoder = {
			module: device.createShaderModule({ code: DECODE_FRAME_WGSL }),
			layout: device.createBindGroupLayout({
				entries: [
					{ binding: 0, visibility, externalTexture: {} },
					{ binding: 1, visibility, sampler: {} },
				],
			}),
			pipelines: new Map(),
		};
		this.frameSampler = device.createSampler({ magFilter: "linear", minFilter: "linear" });
	}

	/**
	 * A linear texture of `frame` turned `quarterTurns` clockwise, then flipped horizontally when
	 * `mirror` is set, reusing `target` when it's the right size.
	 * An opaque frame is imported, which reads a hardware decoder's frame where it is. For a software
	 * decoder's, a copy is about as fast.
	 */
	uploadFrame(
		frame: VideoFrame,
		quarterTurns: number,
		target?: GpuTexture,
		mirror = false,
	): GpuTexture {
		const { displayWidth: width, displayHeight: height } = frame;
		if (frame.format === null || frame.format.includes("A"))
			return this.upload(frame, width, height, quarterTurns, target, true, mirror);
		const output = this.output(width, height, quarterTurns, target);
		this.decode(this.frameDecoder, quarterTurns, mirror, output, [
			{ binding: 0, resource: this.device.importExternalTexture({ source: frame }) },
			{ binding: 1, resource: this.frameSampler },
		]);
		return output;
	}

	/**
	 * A texture of an image, sRGB-encoded and straight-alpha as it is. A `plain` image (8 bits a channel
	 * in sRGB) is copied as bytes into an `rgba8unorm` texture that programs read through an
	 * `rgba8unorm-srgb` view, which the GPU decodes before it filters. Any other is decoded into
	 * half floats, which keep the bits and the gamut beyond sRGB a copy to them preserves.
	 */
	uploadImage(bitmap: ImageBitmap, plain: boolean): GpuTexture {
		if (!plain) return this.upload(bitmap, bitmap.width, bitmap.height, 0);
		const { width, height } = bitmap;
		const texture = this.device.createTexture({
			size: { width, height },
			format: BYTES_FORMAT,
			// The copy of an external image needs COPY_DST and RENDER_ATTACHMENT; COPY_SRC lets it be read back.
			usage:
				GPUTextureUsage.TEXTURE_BINDING |
				GPUTextureUsage.COPY_DST |
				GPUTextureUsage.COPY_SRC |
				GPUTextureUsage.RENDER_ATTACHMENT,
			viewFormats: [DECODED_VIEW_FORMAT],
		});
		this.device.queue.copyExternalImageToTexture(
			{ source: bitmap },
			{ texture, colorSpace: "srgb", premultipliedAlpha: false },
			{ width, height },
		);
		return new GpuTexture(texture, {
			width,
			height,
			format: BYTES_FORMAT,
			mipLevelCount: 1,
			viewFormat: DECODED_VIEW_FORMAT,
		});
	}

	/**
	 * A linear texture of `source` (sRGB-encoded, straight alpha), `width` by
	 * `height` before turning it `quarterTurns` clockwise.
	 */
	private upload(
		source: ImageBitmap | VideoFrame,
		width: number,
		height: number,
		quarterTurns: number,
		target?: GpuTexture,
		keepStaging = false,
		mirror = false,
	): GpuTexture {
		const staging = keepStaging
			? this.keptStaging(width, height)
			: this.stagingTexture(width, height);
		this.device.queue.copyExternalImageToTexture(
			{ source },
			{ texture: staging, colorSpace: "srgb", premultipliedAlpha: false },
			{ width, height },
		);
		const output = this.output(width, height, quarterTurns, target);
		this.decode(this.copyDecoder, quarterTurns, mirror, output, [
			{ binding: 0, resource: staging.createView() },
		]);
		if (!keepStaging) staging.destroy();
		return output;
	}

	/** A texture of `width` by `height` to copy a source into, to be destroyed after decoding. */
	private stagingTexture(width: number, height: number): GPUTexture {
		return this.device.createTexture({
			size: { width, height },
			format: MEDIA_FORMAT,
			usage:
				GPUTextureUsage.TEXTURE_BINDING |
				GPUTextureUsage.COPY_DST |
				GPUTextureUsage.RENDER_ATTACHMENT,
		});
	}

	/** The video staging texture, made again only when the size changes. */
	private keptStaging(width: number, height: number): GPUTexture {
		if (this.videoStaging?.width !== width || this.videoStaging.height !== height) {
			this.videoStaging?.destroy();
			this.videoStaging = this.stagingTexture(width, height);
		}
		return this.videoStaging;
	}

	/** Frees the staging texture kept for video. */
	destroy() {
		this.videoStaging?.destroy();
		this.videoStaging = undefined;
	}

	/** The texture of an image turned `quarterTurns`: `target` when it's the right size. */
	private output(
		width: number,
		height: number,
		quarterTurns: number,
		target?: GpuTexture,
	): GpuTexture {
		const turned = quarterTurns % 2 === 1;
		const size = { width: turned ? height : width, height: turned ? width : height };
		if (target?.width === size.width && target.height === size.height) return target;
		target?.destroy();
		return new GpuTexture(
			this.device.createTexture({
				size,
				format: MEDIA_FORMAT,
				// COPY_SRC: `readFloats` can read decoded media, as it can any other texture.
				usage:
					GPUTextureUsage.TEXTURE_BINDING |
					GPUTextureUsage.RENDER_ATTACHMENT |
					GPUTextureUsage.COPY_SRC,
			}),
			{ ...size, format: "rgba16float", mipLevelCount: 1 },
		);
	}

	private decode(
		decoder: Decoder,
		quarterTurns: number,
		mirror: boolean,
		output: GpuTexture,
		entries: GPUBindGroupEntry[],
	) {
		const encoder = this.device.createCommandEncoder();
		const pass = encoder.beginRenderPass({
			colorAttachments: [
				{ view: output.native.createView(), loadOp: "clear", storeOp: "store" },
			],
		});
		pass.setPipeline(this.decodePipeline(decoder, quarterTurns, mirror));
		pass.setBindGroup(0, this.device.createBindGroup({ layout: decoder.layout, entries }));
		pass.draw(3);
		pass.end();
		this.device.queue.submit([encoder.finish()]);
	}

	private decodePipeline(
		decoder: Decoder,
		quarterTurns: number,
		mirror: boolean,
	): GPURenderPipeline {
		const key = quarterTurns + (mirror ? 4 : 0);
		let pipeline = decoder.pipelines.get(key);
		if (!pipeline) {
			pipeline = this.device.createRenderPipeline({
				layout: this.device.createPipelineLayout({ bindGroupLayouts: [decoder.layout] }),
				vertex: { module: decoder.module },
				fragment: {
					module: decoder.module,
					targets: [{ format: MEDIA_FORMAT }],
					constants: { quarter_turns: quarterTurns, mirror: mirror ? 1 : 0 },
				},
			});
			decoder.pipelines.set(key, pipeline);
		}
		return pipeline;
	}
}
