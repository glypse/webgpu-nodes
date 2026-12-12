import { describe, expect, it } from "bun:test";

import { manifestOf, TIER_FILES } from "./manifest";

describe("manifestOf", () => {
	it("keys each variant by its renderer set and video, and names each tier's binary", () => {
		const manifest = manifestOf([
			{ renderers: "both", video: false, js: "js/both.js", dts: "types/both.d.ts" },
			{ renderers: "both", video: true, js: "js/both-video.js", dts: "types/both.d.ts" },
		]);
		expect(manifest.format).toBe(2);
		expect(Object.keys(manifest.variants)).toEqual(["both", "both-video"]);
		expect(manifest.variants["both-video"]).toEqual({
			renderers: "both",
			video: true,
			js: "js/both-video.js",
			dts: "types/both.d.ts",
		});
		expect(manifest.tiers.base).toBe("wasm/player-core.wasm");
		expect(Object.keys(manifest.tiers).sort()).toEqual(Object.keys(TIER_FILES).sort());
	});
});
