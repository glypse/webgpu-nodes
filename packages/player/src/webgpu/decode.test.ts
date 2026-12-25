import { afterAll, beforeAll, describe, expect, it } from "bun:test";

import { MediaDecoder } from "./decode";

// The WebGPU constants the decoder reads from the global scope; a test run has none.
const TEXTURE_USAGE = { COPY_DST: 2, TEXTURE_BINDING: 4, RENDER_ATTACHMENT: 16 };
const SHADER_STAGE = { FRAGMENT: 2 };
const globals = globalThis as unknown as Record<string, unknown>;
const saved: Record<string, unknown> = {};

beforeAll(() => {
	for (const [name, value] of Object.entries({
		GPUTextureUsage: TEXTURE_USAGE,
		GPUShaderStage: SHADER_STAGE,
	})) {
		saved[name] = globals[name];
		globals[name] = value;
	}
});

afterAll(() => {
	for (const [name, value] of Object.entries(saved)) globals[name] = value;
});

type FakeTexture = {
	width: number;
	height: number;
	format: string;
	viewFormats: string[];
	usage: number;
	destroyed: boolean;
	destroy(): void;
	createView(options?: { format?: string }): object;
};

/** A device that records the textures it makes and destroys. */
function recordingDevice() {
	const made: FakeTexture[] = [];
	const object = () => ({});
	const device = {
		createShaderModule: object,
		createBindGroupLayout: object,
		createSampler: object,
		createPipelineLayout: object,
		createRenderPipeline: object,
		createBindGroup: object,
		createCommandEncoder: () => ({
			beginRenderPass: () => ({
				setPipeline: () => undefined,
				setBindGroup: () => undefined,
				draw: () => undefined,
				end: () => undefined,
			}),
			finish: object,
		}),
		createTexture({
			size,
			usage,
			format,
			viewFormats = [],
		}: {
			size: { width: number; height: number };
			usage: number;
			format: string;
			viewFormats?: string[];
		}) {
			const texture: FakeTexture = {
				width: size.width,
				height: size.height,
				format,
				viewFormats,
				usage,
				destroyed: false,
				destroy() {
					texture.destroyed = true;
				},
				createView: object,
			};
			made.push(texture);
			return texture;
		},
		queue: { copyExternalImageToTexture: () => undefined, submit: () => undefined },
	};
	/** The staging textures (copied into, so with COPY_DST) made, destroyed and still alive. */
	const staging = () => made.filter((t) => t.usage & TEXTURE_USAGE.COPY_DST);
	return {
		device: device as unknown as GPUDevice,
		made: () => made,
		stagingMade: () => staging().length,
		stagingDestroyed: () => staging().filter((t) => t.destroyed).length,
		stagingLive: () => staging().filter((t) => !t.destroyed).length,
	};
}

/** A video frame with alpha, which takes the copy path. */
function alphaFrame(width: number, height: number) {
	return { displayWidth: width, displayHeight: height, format: "RGBA" } as unknown as VideoFrame;
}

describe("MediaDecoder staging", () => {
	it("keeps one staging texture while video frames keep one size", () => {
		const { device, stagingMade, stagingDestroyed, stagingLive } = recordingDevice();
		const decoder = new MediaDecoder(device);
		decoder.uploadFrame(alphaFrame(64, 32), 0);
		decoder.uploadFrame(alphaFrame(64, 32), 0);
		decoder.uploadFrame(alphaFrame(64, 32), 0);
		expect(stagingMade()).toBe(1);
		expect(stagingDestroyed()).toBe(0);
		expect(stagingLive()).toBe(1);
	});

	it("frees the old staging texture and makes one of the new size", () => {
		const { device, stagingMade, stagingDestroyed, stagingLive } = recordingDevice();
		const decoder = new MediaDecoder(device);
		decoder.uploadFrame(alphaFrame(64, 32), 0);
		decoder.uploadFrame(alphaFrame(32, 16), 0);
		expect(stagingMade()).toBe(2);
		expect(stagingDestroyed()).toBe(1);
		expect(stagingLive()).toBe(1);
	});

	it("gives an image its own staging texture and frees it", () => {
		const { device, stagingMade, stagingDestroyed, stagingLive } = recordingDevice();
		const decoder = new MediaDecoder(device);
		decoder.uploadFrame(alphaFrame(64, 32), 0);
		decoder.uploadImage({ width: 64, height: 32 } as unknown as ImageBitmap, false);
		expect(stagingMade()).toBe(2);
		expect(stagingDestroyed()).toBe(1);
		expect(stagingLive()).toBe(1);
	});

	it("keeps a plain image as bytes in one texture that is sampled through an sRGB view", () => {
		const { device, made } = recordingDevice();
		const decoder = new MediaDecoder(device);
		const image = decoder.uploadImage(
			{ width: 64, height: 32 } as unknown as ImageBitmap,
			true,
		);
		expect(made().map((t) => [t.format, t.viewFormats])).toEqual([
			["rgba8unorm", ["rgba8unorm-srgb"]],
		]);
		expect(image.format).toBe("rgba8unorm");
		expect(image.info.viewFormat).toBe("rgba8unorm-srgb");
	});

	it("decodes any other image into half floats through a staging texture", () => {
		const { device, made } = recordingDevice();
		const decoder = new MediaDecoder(device);
		const image = decoder.uploadImage(
			{ width: 64, height: 32 } as unknown as ImageBitmap,
			false,
		);
		expect(made().map((t) => t.format)).toEqual(["rgba16float", "rgba16float"]);
		expect(image.format).toBe("rgba16float");
		expect(image.info.viewFormat).toBeUndefined();
	});

	it("frees the kept staging texture on destroy", () => {
		const { device, stagingLive } = recordingDevice();
		const decoder = new MediaDecoder(device);
		decoder.uploadFrame(alphaFrame(64, 32), 0);
		expect(stagingLive()).toBe(1);
		decoder.destroy();
		expect(stagingLive()).toBe(0);
	});
});
