/**
 * The export in both modes, each drawn on a bare page with a `<root-interface gain="0.5">`: npm,
 * bundled against the built player package and loading its wasm from the player's `wasm/`, and
 * inline, loaded from its folder with the player's inline files beside it. Each draws the element's
 * expected centre pixel with no error events, on each renderer, and the two read back the same canvas.
 */
import { afterAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import { serveExportModes } from "./export-modes-page";
import { type Pixels, probeWebGpu, readCanvas, srgb, until, untilPixel } from "./export-page";
import { absorbFirstReload, chromeBackend, evaluateJson } from "./harness";

setDefaultTimeout(120_000);

const modes = await serveExportModes();
afterAll(modes.stop);

// Decided before the suites are declared: which renderers can run here.
const WEBGPU = await probeWebGpu(modes.origin, "/npm/?renderer=webgl2");

/** The centre pixel the root draws at gain 0.5, as the element's own test expects it. */
const EXPECTED = [srgb(0.5), srgb(0.25), srgb(0.125), 255];

/** Opens `page` for `renderer` in a view of its own, and resolves once the element has drawn or failed. */
async function drawnPixels(page: string, renderer: string): Promise<Pixels> {
	const view = new Bun.WebView({ width: 800, height: 600, backend: await chromeBackend() });
	try {
		await absorbFirstReload(view, modes.origin);
		await view.navigate(`${page}?renderer=${renderer}`);
		await until(
			view,
			`document.querySelector("root-interface").drawnWith !== undefined || document.querySelector("root-interface").hasAttribute("failed")`,
			`${page} to draw or fail`,
		);
		const drawnWith = await evaluateJson<string | null>(
			view,
			`JSON.stringify(document.querySelector("root-interface").drawnWith ?? null)`,
		);
		expect(drawnWith).toBe(renderer);
		await untilPixel(view, EXPECTED, `${page} at gain 0.5`);
		expect(await evaluateJson<string[]>(view, `JSON.stringify(window.__errors)`)).toEqual([]);
		const pixels = await readCanvas(view);
		if (!pixels) throw new Error(`${page}: the canvas is not sized`);
		return pixels;
	} finally {
		view.close();
	}
}

const RENDERERS = WEBGPU ? ["webgpu", "webgl2"] : ["webgl2"];

for (const renderer of RENDERERS) {
	describe(`the export on renderer="${renderer}"`, () => {
		test("npm and inline both draw gain 0.5 with no errors, and read back the same pixels", async () => {
			const npm = await drawnPixels(modes.npm, renderer);
			expect(modes.wasmRequests).toContain("/wasm/player-core.wasm");
			const inline = await drawnPixels(modes.inline, renderer);
			expect(inline.width).toBe(npm.width);
			expect(inline.height).toBe(npm.height);
			expect(inline.data).toEqual(npm.data);
		});
	});
}
