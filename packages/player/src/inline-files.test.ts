import { describe, expect, test } from "bun:test";

import { type InlineManifest, inlinePlayerFiles, rendererSetOf, variantKey } from "./inline-files";

const variant = (renderers: "webgpu" | "webgl2" | "both", video: boolean) => ({
	renderers,
	video,
	js: `js/${variantKey(renderers, video)}.js`,
	dts: `types/${renderers}.d.ts`,
});

const MANIFEST: InlineManifest = {
	format: 2,
	variants: {
		both: variant("both", false),
		"both-video": variant("both", true),
		webgpu: variant("webgpu", false),
		"webgpu-video": variant("webgpu", true),
		webgl2: variant("webgl2", false),
		"webgl2-video": variant("webgl2", true),
	},
	tiers: {
		base: "wasm/player-core.wasm",
		compute: "wasm/player-core-compute.wasm",
		cpu: "wasm/player-core-cpu.wasm",
		"compute-cpu": "wasm/player-core-compute-cpu.wasm",
	},
};

describe("rendererSetOf", () => {
	test("one renderer names its set, both name the both set, in any order", () => {
		expect(rendererSetOf(["webgl2"])).toBe("webgl2");
		expect(rendererSetOf(["webgl2", "webgpu"])).toBe("both");
	});

	test("no renderer is refused", () => {
		expect(() => rendererSetOf([])).toThrow("no renderer");
	});
});

describe("inlinePlayerFiles", () => {
	test("a project without video takes the element, its declarations and its tier's binary", () => {
		expect(
			inlinePlayerFiles(MANIFEST, {
				wasm: "player-core.wasm",
				video: false,
				renderers: ["webgpu", "webgl2"],
			}),
		).toEqual([
			{ from: "js/both.js", to: "player/js/element.js" },
			{ from: "types/both.d.ts", to: "player/js/element.d.ts" },
			{ from: "wasm/player-core.wasm", to: "player/wasm/player-core.wasm" },
		]);
	});

	test("a video project takes the video variant of its renderer set", () => {
		const files = inlinePlayerFiles(MANIFEST, {
			wasm: "player-core-compute.wasm",
			video: true,
			renderers: ["webgl2"],
		});
		expect(files[0]).toEqual({ from: "js/webgl2-video.js", to: "player/js/element.js" });
		expect(files[1]).toEqual({ from: "types/webgl2.d.ts", to: "player/js/element.d.ts" });
	});

	test("never takes another tier's binary", () => {
		const files = inlinePlayerFiles(MANIFEST, {
			wasm: "player-core-cpu.wasm",
			video: false,
			renderers: ["webgpu"],
		});
		expect(files.filter((file) => file.to.startsWith("player/wasm/"))).toEqual([
			{ from: "wasm/player-core-cpu.wasm", to: "player/wasm/player-core-cpu.wasm" },
		]);
	});

	test("a variant or binary the manifest lacks is refused", () => {
		const incomplete: InlineManifest = {
			...MANIFEST,
			variants: { both: variant("both", false) },
		};
		expect(() =>
			inlinePlayerFiles(incomplete, {
				wasm: "player-core.wasm",
				video: true,
				renderers: ["webgpu", "webgl2"],
			}),
		).toThrow("no both-video variant");
		expect(() =>
			inlinePlayerFiles(MANIFEST, {
				wasm: "missing.wasm",
				video: false,
				renderers: ["webgpu"],
			}),
		).toThrow("no binary missing.wasm");
	});
});
