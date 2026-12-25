/**
 * Decoded video frames on both renderers, in one page. Each case's frames come from a `VideoEncoder`
 * and `VideoDecoder` there, and every frame, at every quarter turn, must read back the same on WebGL 2
 * and WebGPU to within one step of 255 per channel. A frame with alpha is compared the same way.
 *
 * The cases: HD and SD paintings in three codecs, a small painting, and grey ramps of every level from
 * 0 to 255. The dark levels are where a wrong upload shows first: a dark level read as black.
 */
import { afterAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { join } from "node:path";

import { probeWebGpu } from "./export-page";
import { absorbFirstReload, chromeBackend, evaluateJson } from "./harness";

setDefaultTimeout(240_000);

type Kind = "paint" | "ramp";

/**
 * Each case: a codec the browser encodes and decodes in software here, its frame size, how many
 * frames, and what they show. The SD clip's colour space is whatever its codec leaves unspecified.
 */
const CASES: readonly {
	name: string;
	codec: string;
	width: number;
	height: number;
	frames: number;
	kind: Kind;
}[] = [
	{ name: "H.264 HD", codec: "avc1.42001f", width: 1280, height: 720, frames: 3, kind: "paint" },
	{ name: "VP9 HD", codec: "vp09.00.10.08", width: 1280, height: 720, frames: 3, kind: "paint" },
	{ name: "VP8 HD", codec: "vp8", width: 1280, height: 720, frames: 3, kind: "paint" },
	{ name: "VP8 SD", codec: "vp8", width: 720, height: 576, frames: 3, kind: "paint" },
	{ name: "VP9 small", codec: "vp09.00.10.08", width: 64, height: 64, frames: 3, kind: "paint" },
	{
		name: "H.264 grey ramp",
		codec: "avc1.42001f",
		width: 256,
		height: 16,
		frames: 1,
		kind: "ramp",
	},
	{
		name: "VP9 grey ramp",
		codec: "vp09.00.10.08",
		width: 256,
		height: 16,
		frames: 1,
		kind: "ramp",
	},
	{ name: "VP8 grey ramp", codec: "vp8", width: 256, height: 16, frames: 1, kind: "ramp" },
];

type Comparison = {
	codec: string;
	format: string | null;
	colourSpace: {
		primaries: string | null;
		transfer: string | null;
		matrix: string | null;
		fullRange: boolean | null;
	};
	frames: number;
	steps: { turns: number; max: number; differ: number; of: number }[];
	alphaNonzero: number;
	alphaMax: number;
};

const PAGE = await Bun.build({
	entrypoints: [join(import.meta.dir, "media-page.ts")],
	target: "browser",
	format: "esm",
	// The page's `$player` is the sources, not the package's build.
	conditions: ["webgpu-nodes-source"],
});
const [script] = PAGE.outputs;
if (!PAGE.success || !script) {
	throw new Error(`bundling the page failed: ${PAGE.logs.map((log) => log.message).join("\n")}`);
}
const pageScript = await script.text();

const server = Bun.serve({
	port: 0,
	fetch(request) {
		const url = new URL(request.url);
		if (url.pathname === "/media.js") {
			return new Response(pageScript, { headers: { "content-type": "text/javascript" } });
		}
		return new Response(
			`<!doctype html><meta charset="utf-8"><script type="module" src="/media.js"></script>`,
			{ headers: { "content-type": "text/html" } },
		);
	},
});
const origin = server.url.origin;
afterAll(() => server.stop(true));

const WEBGPU = await probeWebGpu(origin, "/");

describe.skipIf(!WEBGPU)("decoded video on both renderers", () => {
	let view: Bun.WebView | undefined;

	afterAll(() => {
		view?.close();
	});

	/** Runs the page's comparison; a page error fails the test with its stack. */
	async function compare(page: Bun.WebView, c: (typeof CASES)[number]): Promise<Comparison> {
		const call = `window.compare(${JSON.stringify(c.codec)}, ${String(c.width)}, ${String(c.height)}, ${String(c.frames)}, ${JSON.stringify(c.kind)})`;
		const result = await evaluateJson<Comparison | { error: string }>(
			page,
			`new Promise(async (resolve) => { try { resolve(JSON.stringify(await ${call})); } catch (e) { resolve(JSON.stringify({ error: String((e && e.stack) || e) })); } })`,
		);
		if ("error" in result) throw new Error(result.error);
		return result;
	}

	for (const c of CASES) {
		test(`${c.name} (${c.codec}, ${String(c.width)}x${String(c.height)}) reads back the same on both renderers at every quarter turn, within one step`, async () => {
			if (!view) {
				view = new Bun.WebView({
					width: 800,
					height: 600,
					backend: await chromeBackend(),
					console: (type, ...args) => {
						if (type === "error") console.error(...args.map(String));
					},
				});
				await absorbFirstReload(view, origin);
				await view.navigate(`${origin}/`);
			}
			const result = await compare(view, c);
			expect(result.frames).toBe(c.frames);
			expect(result.format).not.toBeNull();
			// Each frame at four quarter turns; the alpha frame is reported on its own.
			expect(result.steps.length).toBe(c.frames * 4);
			for (const step of result.steps) expect(step.max).toBeLessThanOrEqual(1);
			expect(result.alphaNonzero).toBeGreaterThan(0);
			expect(result.alphaMax).toBeLessThanOrEqual(1);
		});
	}
});
