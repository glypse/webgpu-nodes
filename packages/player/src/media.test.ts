import { afterEach, beforeEach, expect, mock, test } from "bun:test";

import type { Backend } from "./backend";
import { MediaLibrary } from "./media";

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
