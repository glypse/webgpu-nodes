import { describe, expect, it } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { brotliCompressSync, constants } from "node:zlib";

import type { InlineManifest } from "../src/inline-files";

/**
 * The most an inline element may weigh, in brotli at maximum quality: its JS plus its largest WASM
 * tier. The video variants also hold mediabunny, so they get a higher ceiling. Sizes are reported
 * by `packages/core`'s `check-player-size`; this ceiling catches accidents.
 */
const CEILING = 150_000;
const VIDEO_CEILING = 220_000;

function brotli(bytes: Uint8Array): number {
	return brotliCompressSync(bytes, {
		params: { [constants.BROTLI_PARAM_QUALITY]: constants.BROTLI_MAX_QUALITY },
	}).length;
}

const inline = join(import.meta.dir, "../inline");
const manifestPath = join(inline, "manifest.json");

describe("inline element size", () => {
	it("each variant's JS plus its largest WASM tier is within the ceiling", () => {
		const manifest = JSON.parse(readFileSync(manifestPath, "utf8")) as InlineManifest;
		const largestTier = Math.max(
			...Object.values(manifest.tiers).map((file) =>
				brotli(readFileSync(join(inline, file))),
			),
		);
		for (const [name, variant] of Object.entries(manifest.variants)) {
			const js = brotli(readFileSync(join(inline, variant.js)));
			const total = js + largestTier;
			const ceiling = variant.video ? VIDEO_CEILING : CEILING;
			expect(total, `${name} is ${String(total)} bytes brotli`).toBeLessThanOrEqual(ceiling);
		}
	});
});
