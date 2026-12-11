import { describe, expect, test } from "bun:test";

import { type InlineManifest, inlinePlayerFiles } from "./inline-files";

const MANIFEST: InlineManifest = {
	format: 1,
	entry: "js/element.js",
	files: [
		"js/element.js",
		"wasm/player-core-compute-cpu.wasm",
		"wasm/player-core-compute.wasm",
		"wasm/player-core-cpu.wasm",
		"wasm/player-core.wasm",
	],
	video: ["js/chunk-tk3h1jre.js"],
};

describe("inlinePlayerFiles", () => {
	test("a project without video takes the element and its binary of the tier, not the video chunks", () => {
		expect(inlinePlayerFiles(MANIFEST, { wasm: "player-core.wasm", video: false })).toEqual([
			"js/element.js",
			"wasm/player-core.wasm",
		]);
	});

	test("a project with video also takes the video-only chunks", () => {
		expect(
			inlinePlayerFiles(MANIFEST, { wasm: "player-core-compute.wasm", video: true }),
		).toEqual(["js/element.js", "js/chunk-tk3h1jre.js", "wasm/player-core-compute.wasm"]);
	});

	test("never takes another tier's binary", () => {
		const files = inlinePlayerFiles(MANIFEST, { wasm: "player-core-cpu.wasm", video: false });
		expect(files.filter((path) => path.startsWith("wasm/"))).toEqual([
			"wasm/player-core-cpu.wasm",
		]);
	});
});
