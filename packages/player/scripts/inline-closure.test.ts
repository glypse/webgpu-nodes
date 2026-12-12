import { expect, test } from "bun:test";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, posix } from "node:path";

import type { RendererKind } from "../src/exported";
import { type InlineFile, inlinePlayerFiles, type RendererSet } from "../src/inline-files";
import { buildInline } from "./build-inline";

/**
 * Relative references in a shipped JS file, as the minified output writes them: `from"./x"` and
 * `import"./x"` (static), `import("./x")` (dynamic), and `new URL("../x", import.meta.url)`. Only
 * string literals match.
 */
const REFERENCE =
	/\b(?:from|import)\s*\(?\s*["'](\.{1,2}\/[^"']+)["']|new URL\(\s*["'](\.{1,2}\/[^"']+)["']\s*,\s*import\.meta\.url/g;

function referencesOf(text: string): string[] {
	return [...text.matchAll(REFERENCE)].map((m) => m[1] ?? m[2] ?? "");
}

const RENDERERS: Record<RendererSet, RendererKind[]> = {
	both: ["webgpu", "webgl2"],
	webgpu: ["webgpu"],
	webgl2: ["webgl2"],
};

test("every shipped combination of renderers, video and tier resolves its relative references", async () => {
	const out = await mkdtemp(join(tmpdir(), "player-inline-closure-"));
	try {
		const manifest = await buildInline(out);
		const tiers = Object.values(manifest.tiers).map((file) => posix.basename(file));
		expect(tiers.length).toBe(4);

		const problems: string[] = [];
		for (const variant of Object.values(manifest.variants)) {
			for (const wasm of tiers) {
				const label = `${variant.renderers}, video=${String(variant.video)}, wasm=${wasm}`;
				const shipped: InlineFile[] = inlinePlayerFiles(manifest, {
					wasm,
					video: variant.video,
					renderers: RENDERERS[variant.renderers],
				});
				const to = new Set(shipped.map((file) => file.to));
				expect(to.size).toBe(shipped.length);
				for (const { from, to: target } of shipped) {
					if (!(await Bun.file(join(out, from)).exists())) {
						problems.push(`[${label}] ${from} is not built`);
					}
					if (!target.endsWith(".js")) continue;
					const text = await Bun.file(join(out, from)).text();
					for (const ref of referencesOf(text)) {
						const resolved = posix.normalize(posix.join(posix.dirname(target), ref));
						if (!to.has(resolved)) {
							problems.push(
								`[${label}] ${target} references ${ref} (${resolved}), which is not shipped`,
							);
						}
					}
				}
				expect(shipped.filter((file) => file.to.startsWith("player/wasm/")).length).toBe(1);
			}
		}
		expect(problems).toEqual([]);
	} finally {
		await rm(out, { recursive: true, force: true });
	}
}, 120_000);
