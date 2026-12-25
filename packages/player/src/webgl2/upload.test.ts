import { describe, expect, it } from "bun:test";

import { MediaUploader, sourceTexel, turnedSize } from "./upload";

describe("turnedSize", () => {
	it("swaps the sides on odd quarter turns", () => {
		expect(turnedSize(4, 2, 0)).toEqual({ width: 4, height: 2 });
		expect(turnedSize(4, 2, 1)).toEqual({ width: 2, height: 4 });
		expect(turnedSize(4, 2, 2)).toEqual({ width: 4, height: 2 });
		expect(turnedSize(4, 2, 3)).toEqual({ width: 2, height: 4 });
		expect(turnedSize(4, 2, -1)).toEqual({ width: 2, height: 4 });
	});
});

describe("sourceTexel", () => {
	it("maps every texel of the turned image to one source texel", () => {
		for (let width = 1; width <= 6; width++) {
			for (let height = 1; height <= 6; height++) {
				for (let q = 0; q < 4; q++) {
					const size = turnedSize(width, height, q);
					const seen = new Set<string>();
					for (let y = 0; y < size.height; y++) {
						for (let x = 0; x < size.width; x++) {
							const s = sourceTexel(x, y, width, height, q);
							expect(s.x).toBeGreaterThanOrEqual(0);
							expect(s.x).toBeLessThan(width);
							expect(s.y).toBeGreaterThanOrEqual(0);
							expect(s.y).toBeLessThan(height);
							seen.add(`${String(s.x)},${String(s.y)}`);
						}
					}
					expect(seen.size).toBe(width * height);
				}
			}
		}
	});

	it("turns clockwise: the source's top left lands at the top right", () => {
		// 3 wide, 2 high: the turned image is 2 wide, 3 high.
		expect(sourceTexel(1, 0, 3, 2, 1)).toEqual({ x: 0, y: 0 });
		// The source's bottom left goes to the top left.
		expect(sourceTexel(0, 0, 3, 2, 1)).toEqual({ x: 0, y: 1 });
	});

	it("turns half way round by reversing both axes", () => {
		expect(sourceTexel(0, 0, 3, 2, 2)).toEqual({ x: 2, y: 1 });
	});

	it("turns counter-clockwise for three quarter turns", () => {
		// The source's top right goes to the top left.
		expect(sourceTexel(0, 0, 3, 2, 3)).toEqual({ x: 2, y: 0 });
	});
});

/**
 * A WebGL2 context that records what the uploader does with its textures. Named
 * constants are their own names; every other call returns an object, or nothing.
 */
function recordingGl() {
	const bound: { texture?: object } = {};
	const staging = new Set<object>();
	const deleted: object[] = [];
	const made: object[] = [];
	let subImages = 0;
	const storage: unknown[] = [];
	let draws = 0;
	const gl = new Proxy(
		{},
		{
			get(_target, name) {
				if (typeof name !== "string") return undefined;
				if (name === "getExtension") return () => ({});
				if (name === "createTexture") {
					return () => {
						const texture = {};
						made.push(texture);
						return texture;
					};
				}
				if (name === "bindTexture")
					return (_target: string, texture: object) => (bound.texture = texture);
				if (name === "drawArrays") {
					return () => {
						draws++;
					};
				}
				if (name === "texStorage2D") {
					return (_target: string, _levels: number, format: string) => {
						storage.push(format);
						if (format === "RGBA8" && bound.texture) staging.add(bound.texture);
					};
				}
				if (name === "texImage2D") {
					return (_target: string, _level: number, format: string) => {
						if (format === "RGBA8" && bound.texture) staging.add(bound.texture);
					};
				}
				if (name === "texSubImage2D") {
					return () => {
						subImages++;
					};
				}
				if (name === "deleteTexture") {
					return (texture: object) => {
						deleted.push(texture);
					};
				}
				if (name === "getShaderParameter" || name === "getProgramParameter")
					return () => true;
				if (name === "createShader" || name === "createProgram") return () => ({});
				if (name === "createVertexArray" || name === "createFramebuffer") return () => ({});
				if (name === "getUniformLocation") return () => ({});
				if (/^[A-Z0-9_]+$/.test(name)) return name;
				return () => undefined;
			},
		},
	) as unknown as WebGL2RenderingContext;
	return {
		gl,
		/** The internal formats of every texture storage made, and the draws so far. */
		storage: () => storage,
		draws: () => draws,
		/** Calls to texSubImage2D so far. */
		subImages: () => subImages,
		/** Staging textures made and not yet deleted. */
		liveStaging: () => [...staging].filter((texture) => !deleted.includes(texture)).length,
		stagingMade: () => [...staging].length,
		stagingDeleted: () => deleted.filter((texture) => staging.has(texture)).length,
	};
}

/** A video frame's shape, all the uploader reads of one. */
function frameOf(width: number, height: number) {
	return { displayWidth: width, displayHeight: height } as unknown as VideoFrame;
}

describe("MediaUploader staging", () => {
	it("keeps one staging texture while video frames keep one size", () => {
		const { gl, liveStaging, stagingMade, stagingDeleted } = recordingGl();
		const uploader = new MediaUploader(gl);
		uploader.videoFrame(frameOf(64, 32), 0);
		uploader.videoFrame(frameOf(64, 32), 0);
		uploader.videoFrame(frameOf(64, 32), 0);
		expect(stagingMade()).toBe(1);
		expect(stagingDeleted()).toBe(0);
		expect(liveStaging()).toBe(1);
	});

	it("frees the old staging texture and makes one of the new size", () => {
		const { gl, liveStaging, stagingMade, stagingDeleted } = recordingGl();
		const uploader = new MediaUploader(gl);
		uploader.videoFrame(frameOf(64, 32), 0);
		uploader.videoFrame(frameOf(32, 16), 0);
		expect(stagingMade()).toBe(2);
		expect(stagingDeleted()).toBe(1);
		expect(liveStaging()).toBe(1);
	});

	it("gives an image its own staging texture and frees it", () => {
		const { gl, liveStaging, stagingMade, stagingDeleted } = recordingGl();
		const uploader = new MediaUploader(gl);
		uploader.videoFrame(frameOf(64, 32), 0);
		uploader.image({ width: 64, height: 32 } as unknown as ImageBitmap, false);
		expect(stagingMade()).toBe(2);
		expect(stagingDeleted()).toBe(1);
		expect(liveStaging()).toBe(1);
	});

	it("fills every video frame's staging texture by texImage2D, not texSubImage2D", () => {
		const { gl, subImages, stagingMade, liveStaging } = recordingGl();
		const uploader = new MediaUploader(gl);
		uploader.videoFrame(frameOf(64, 32), 0);
		uploader.videoFrame(frameOf(64, 32), 1);
		expect(subImages()).toBe(0);
		expect(stagingMade()).toBe(1);
		expect(liveStaging()).toBe(1);
	});

	it("fills an image's staging texture by texSubImage2D into immutable storage", () => {
		const { gl, subImages, stagingMade } = recordingGl();
		const uploader = new MediaUploader(gl);
		uploader.image({ width: 64, height: 32 } as unknown as ImageBitmap, false);
		expect(subImages()).toBe(1);
		expect(stagingMade()).toBe(1);
	});

	it("keeps a plain image as sRGB bytes in one texture, with no decoding pass", () => {
		const { gl, storage, draws, subImages } = recordingGl();
		const uploader = new MediaUploader(gl);
		const uploaded = uploader.image({ width: 64, height: 32 } as unknown as ImageBitmap, true);
		expect(storage()).toEqual([0x8c43]);
		expect(subImages()).toBe(1);
		expect(draws()).toBe(0);
		expect(uploaded.bytes).toBe(true);
	});

	it("decodes any other image into half floats", () => {
		const { gl, storage, draws } = recordingGl();
		const uploader = new MediaUploader(gl);
		const uploaded = uploader.image({ width: 64, height: 32 } as unknown as ImageBitmap, false);
		expect(storage()).toEqual(["RGBA8", "RGBA16F"]);
		expect(draws()).toBe(1);
		expect(uploaded.bytes).toBeUndefined();
	});

	it("frees the kept staging texture on destroy", () => {
		const { gl, liveStaging } = recordingGl();
		const uploader = new MediaUploader(gl);
		uploader.videoFrame(frameOf(64, 32), 0);
		expect(liveStaging()).toBe(1);
		uploader.destroy();
		expect(liveStaging()).toBe(0);
	});
});
