import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";

import type { Backend } from "./backend";
import type { CameraPicture } from "./live/camera";
import { cameraOf, MediaLibrary } from "./media";
import type { FrameOptions } from "./video";

/** A sample of the fake video: half a second of it, from `timestamp`. */
type FakeSample = {
	timestamp: number;
	duration: number;
	rotation: number;
	close: () => void;
	toVideoFrame: () => { close: () => void };
};

/** The fake video's samples from the one covering `from`, to its end at ten seconds. */
function* fakeSamples(from: number): Generator<FakeSample, void> {
	for (let timestamp = Math.floor(from * 2) / 2; timestamp < 10; timestamp += 0.5) {
		yield {
			timestamp,
			duration: 0.5,
			rotation: 0,
			close: () => undefined,
			toVideoFrame: () => ({ close: () => undefined }),
		};
	}
}

// Stands in for the decoder: a ten second video with a sample every half second.
void mock.module("./video", () => {
	const track = {
		canDecode: () => Promise.resolve(true),
		getDisplayWidth: () => Promise.resolve(2),
		getDisplayHeight: () => Promise.resolve(2),
	};
	return {
		openInput: () => ({
			getPrimaryVideoTrack: () => Promise.resolve(track),
			computeDuration: () => Promise.resolve(10),
			dispose: () => undefined,
		}),
		sinksOf: () => ({
			sink: { samples: fakeSamples },
			packets: { getKeyPacket: () => Promise.resolve(undefined) },
		}),
		// The file's frames, as `video.ts` reads them: the fake samples, each closed once given.
		framesOf: async function* (_file: Blob, options: FrameOptions) {
			options.checkSize(2, 2);
			options.report({ width: 2, height: 2, duration: 10 });
			for (const sample of fakeSamples(0)) {
				if (options.signal?.aborted) return;
				await Promise.resolve();
				const frame = sample.toVideoFrame() as unknown as VideoFrame;
				yield { frame, start: sample.timestamp, end: sample.timestamp + sample.duration };
				sample.close();
			}
		},
	};
});

const original = globalThis.createImageBitmap;

beforeEach(() => {
	globalThis.createImageBitmap = () =>
		Promise.resolve({ width: 2, height: 2, close: () => undefined } as ImageBitmap);
});

afterEach(() => {
	globalThis.createImageBitmap = original;
});

test("an asset's version changes with its file and once it's decoded, and not otherwise", async () => {
	const backend = {
		maxTextureDimension: 8,
		emptyTexture: {},
		uploadImage: () => Promise.resolve({ destroy: () => undefined }),
	} as unknown as Backend;
	const media = new MediaLibrary(backend);
	let file = new Blob(["first"]);
	media.setFiles(() => file);
	const view = { key: "0", asset: "image", video: false, seconds: NaN };

	const opened = media.version("image");
	expect(media.version("image")).toBe(opened);
	await media.ready(view);
	const loaded = media.version("image");
	expect(loaded).toBeGreaterThan(opened);
	await media.ready(view);
	expect(media.version("image")).toBe(loaded);

	// Replaced by one of the same size.
	file = new Blob(["second"]);
	const replaced = media.version("image");
	expect(replaced).toBeGreaterThan(loaded);
	await media.ready(view);
	expect(media.version("image")).toBeGreaterThan(replaced);
});

test("a video's held samples have ids of their own, given after decoding, seeking and closing", async () => {
	const backend = {
		maxTextureDimension: 8,
		emptyTexture: {},
		uploadVideoFrame: () => ({ destroy: () => undefined }),
	} as unknown as Backend;
	const media = new MediaLibrary(backend);
	const file = new Blob(["clip"]);
	media.setFiles(() => file);
	const view = { key: "0", asset: "clip", video: true, seconds: 0.2 };

	expect(media.samples("clip")).toEqual([]);
	media.texture(view);
	const opened = media.version("clip");
	await media.ready(view);
	expect(media.samples("clip")).toEqual([{ id: 1, start: 0, end: 0.5 }]);
	// Decoded samples don't change what an asset's version says: the core signs them instead.
	expect(media.version("clip")).toBe(opened);

	await media.ready({ ...view, seconds: 1.2 });
	expect(media.samples("clip")).toEqual([
		{ id: 1, start: 0, end: 0.5 },
		{ id: 2, start: 0.5, end: 1 },
		{ id: 3, start: 1, end: 1.5 },
	]);

	// Reading on to six seconds keeps only the latest few samples.
	await media.ready({ ...view, seconds: 6.2 });
	const latest = Math.max(...media.samples("clip").map((sample) => sample.id));
	expect(latest).toBeGreaterThan(3);

	// Seeking back starts the held samples over, with the next ids.
	await media.ready({ ...view, seconds: 0.1 });
	expect(media.samples("clip")).toEqual([{ id: latest + 1, start: 0, end: 0.5 }]);

	// A file replaced has none until it's decoded.
	const other = new Blob(["other"]);
	media.setFiles(() => other);
	expect(media.samples("clip")).toEqual([]);

	media.destroy();
	expect(media.samples("clip")).toEqual([]);
});

describe("a camera's picture", () => {
	type Upload = { mirror: boolean | undefined; target: unknown };

	function camera() {
		const uploads: Upload[] = [];
		const closed: number[] = [];
		const made: unknown[] = [];
		const backend = {
			maxTextureDimension: 8,
			emptyTexture: { empty: true },
			uploadVideoFrame: (
				_frame: unknown,
				_turns: number,
				target: unknown,
				mirror?: boolean,
			) => {
				uploads.push({ mirror, target });
				const texture = target ?? { destroy: () => undefined };
				made.push(texture);
				return texture;
			},
		} as unknown as Backend;
		const original = globalThis.VideoFrame;
		globalThis.VideoFrame = class {
			constructor() {
				closed.push(0);
			}
			close() {
				closed.push(1);
			}
		} as unknown as typeof VideoFrame;
		let picture: CameraPicture | undefined;
		const media = new MediaLibrary(backend);
		media.cameras = { picture: () => picture };
		return {
			media,
			uploads,
			closed,
			give: (version: number) => {
				picture = { version, width: 4, height: 2, source: {} as CanvasImageSource };
			},
			restore: () => {
				globalThis.VideoFrame = original;
			},
			backend,
		};
	}

	test("is told apart by its name: the device and whether it is mirrored", () => {
		expect(cameraOf("camera:mirror:")).toEqual({ device: "", mirror: true });
		expect(cameraOf("camera:plain:a1:b2")).toEqual({ device: "a1:b2", mirror: false });
		expect(cameraOf("camera:other:x")).toBeUndefined();
		expect(cameraOf("photo")).toBeUndefined();
	});

	test("is transparent and 1 by 1 until there is one, then sized as it is", () => {
		const c = camera();
		try {
			const view = { key: "0", asset: "camera:mirror:", video: false, seconds: NaN };
			expect(c.media.texture(view)).toBe(c.backend.emptyTexture);
			expect(c.media.info("camera:mirror:")).toBeUndefined();
			expect(c.media.version("camera:mirror:")).toBe(0);
			c.give(5);
			expect(c.media.info("camera:mirror:")).toEqual({ width: 4, height: 2, duration: 0 });
			expect(c.media.version("camera:mirror:")).toBe(5);
		} finally {
			c.restore();
		}
	});

	test("is uploaded when it is new, mirrored as its name says, into the texture it had", () => {
		const c = camera();
		try {
			const mirrored = { key: "0", asset: "camera:mirror:", video: false, seconds: NaN };
			const plain = { key: "1", asset: "camera:plain:", video: false, seconds: NaN };
			c.give(1);
			const first = c.media.texture(mirrored);
			c.media.texture(mirrored);
			expect(c.uploads.length).toBe(1);
			c.media.texture(plain);
			expect(c.uploads.map((u) => u.mirror)).toEqual([true, false]);
			c.give(2);
			expect(c.media.texture(mirrored)).toBe(first);
			expect(c.uploads.length).toBe(3);
			expect(c.uploads[2]?.target).toBe(first);
			// Every frame made is closed.
			expect(c.closed.filter((n) => n === 1).length).toBe(3);
		} finally {
			c.restore();
		}
	});

	test("an exact frame doesn't wait for a camera", async () => {
		const c = camera();
		try {
			await c.media.ready({ key: "0", asset: "camera:mirror:", video: false, seconds: NaN });
		} finally {
			c.restore();
		}
	});
});

describe("a file's frames", () => {
	const backend = {
		maxTextureDimension: 8,
		emptyTexture: {},
	} as unknown as Backend;

	test("are every sample of the video, in order, from its first to its last", async () => {
		const media = new MediaLibrary(backend);
		const file = new Blob(["video"]);
		media.setFiles(() => file);
		const starts: number[] = [];
		for await (const picture of media.frames("clip")) {
			starts.push(picture.start);
			expect(picture.end).toBeCloseTo(picture.start + 0.5, 9);
			picture.frame.close();
		}
		expect(starts).toEqual(Array.from({ length: 20 }, (_, i) => i * 0.5));
		expect(media.info("clip")).toMatchObject({ duration: 10 });
	});

	test("stop at once when the signal aborts, and the pictures so far were given", async () => {
		const media = new MediaLibrary(backend);
		media.setFiles(() => new Blob(["video"]));
		const controller = new AbortController();
		const starts: number[] = [];
		for await (const picture of media.frames("clip", controller.signal)) {
			starts.push(picture.start);
			picture.frame.close();
			if (starts.length === 3) controller.abort();
		}
		expect(starts).toEqual([0, 0.5, 1]);
	});

	test("an asset with no file, or a camera, has no frames to read", async () => {
		const media = new MediaLibrary(backend);
		media.setFiles(() => undefined);
		await expect(media.frames("clip").next()).rejects.toThrow("clip has no file.");
		await expect(media.frames("camera:mirror:").next()).rejects.toThrow(
			"A camera has no file to read.",
		);
	});
});
