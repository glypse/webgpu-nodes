import { afterEach, beforeEach, expect, test } from "bun:test";

import type { Backend } from "./backend";
import { MediaLibrary } from "./media";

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
