import { describe, expect, it } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import type { InlineManifest } from "../src/inline-files";

/**
 * Gzip size at level 9, in bytes, per inline variant. Each budget is the size it was measured at
 * plus about 0.3%, rounded to tens. Lower a budget when its variant shrinks.
 */
const INLINE_BUDGETS: Record<string, number> = {
	both: 25340,
	"both-video": 92620,
	webgpu: 18860,
	"webgpu-video": 86160,
	webgl2: 19600,
	"webgl2-video": 86870,
};

const inline = join(import.meta.dir, "../inline");
const manifestPath = join(inline, "manifest.json");

describe("inline element size", () => {
	it("each variant's gzipped js is within its budget", () => {
		const manifest = JSON.parse(readFileSync(manifestPath, "utf8")) as InlineManifest;
		for (const [name, variant] of Object.entries(manifest.variants)) {
			const budget = INLINE_BUDGETS[name];
			if (budget === undefined) throw new Error(`${name} has no size budget`);
			const size = Bun.gzipSync(readFileSync(join(inline, variant.js)), { level: 9 }).length;
			expect(size, `${name} is ${String(size)} bytes gzipped`).toBeLessThanOrEqual(budget);
		}
	});
});
