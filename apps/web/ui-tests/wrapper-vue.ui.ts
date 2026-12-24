/**
 * The Vue wrapper of the root-interface export, mounted in a page on each renderer. The app
 * mounts it with `gain` 0.5 through `createApp`, the way a Vue app does, and keeps the
 * component's public instance as `window.__instance` (its exposed `pause()`). A `noGpu` query
 * hides `navigator.gpu`, so a page asking for WebGPU is refused: the wrapper's `error` emit is
 * recorded as `window.__emitted`.
 */
import { afterAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import { probeWebGpu, srgb, until, untilPixel } from "./export-page";
import { absorbFirstReload, chromeBackend, evaluateJson } from "./harness";
import { canvasAndCss, serveWrapperPage } from "./wrapper-page";

setDefaultTimeout(60_000);

const page = await serveWrapperPage({
	framework: "vue",
	app: {
		file: "app.ts",
		source: (wrapper) => `import { createApp } from "vue";
import RootInterface from "${wrapper}";
const params = new URLSearchParams(location.search);
if (params.has("noGpu")) Object.defineProperty(navigator, "gpu", { value: undefined });
window.__emitted = [];
window.__instance = createApp(RootInterface, {
	gain: 0.5,
	renderer: params.get("renderer") ?? undefined,
	pixelRatio: Number(params.get("pixelRatio")) || undefined,
	maxPixels: Number(params.get("maxPixels")) || undefined,
	onError: (message) => window.__emitted.push(message),
}).mount("#app");`,
	},
});
afterAll(() => page.stop());

// Decided before the suites are declared: which of them can run here.
const WEBGPU = await probeWebGpu(page.origin, "/?renderer=webgl2");

/** Opens the page with `query` in a view of its own. */
async function open(query: string): Promise<Bun.WebView> {
	const view = new Bun.WebView({ width: 800, height: 600, backend: await chromeBackend() });
	await absorbFirstReload(view, page.origin);
	await view.navigate(`${page.origin}/?${query}`);
	return view;
}

/** The renderer the element drew with, once it has drawn. */
async function drawnWith(view: Bun.WebView): Promise<string> {
	await until(
		view,
		`document.querySelector("root-interface").drawnWith !== undefined`,
		"the element to draw",
	);
	return evaluateJson<string>(
		view,
		`JSON.stringify(document.querySelector("root-interface").drawnWith)`,
	);
}

/** The gain 0.5 drawing, on a renderer the page asks for: the tint (1, 0.5, 0.25) times gain. */
function drawingChecks(renderer: string, expected: string) {
	describe(`the Vue wrapper drawn with ${expected} (renderer="${renderer}")`, () => {
		test("draws gain 0.5 with the tint as a property, and pause() stops it through the instance", async () => {
			const view = await open(`renderer=${renderer}`);
			try {
				await until(view, `window.__instance !== undefined`, "the app to mount");
				expect(await drawnWith(view)).toBe(expected);
				await untilPixel(
					view,
					[srgb(0.5), srgb(0.25), srgb(0.125), 255],
					"the gain 0.5 pixel",
				);
				// Vue set the tint as a DOM property: the element holds the array, with no attribute.
				expect(
					await evaluateJson<number[]>(
						view,
						`JSON.stringify([...document.querySelector("root-interface").tint])`,
					),
				).toEqual([1, 0.5, 0.25]);
				expect(
					await evaluateJson<boolean>(
						view,
						`JSON.stringify(document.querySelector("root-interface").hasAttribute("tint"))`,
					),
				).toBe(false);

				await view.evaluate(`window.__instance.pause()`);
				await until(
					view,
					`document.querySelector("root-interface").playing === false`,
					"the element to pause",
				);
			} finally {
				view.close();
			}
		});
	});
}

drawingChecks("webgl2", "webgl2");
if (WEBGPU) drawingChecks("webgpu", "webgpu");

describe("the Vue wrapper's canvas size options", () => {
	test("pixelRatio draws the canvas at that ratio of its CSS size", async () => {
		const view = await open("renderer=webgl2&pixelRatio=0.5");
		try {
			await drawnWith(view);
			const { canvas, css } = await canvasAndCss(view);
			expect(canvas).toEqual([Math.round(css[0] * 0.5), Math.round(css[1] * 0.5)]);
		} finally {
			view.close();
		}
	});

	test("maxPixels shrinks the canvas to fit, keeping its shape", async () => {
		const view = await open("renderer=webgl2&maxPixels=10000");
		try {
			await drawnWith(view);
			const { canvas, css } = await canvasAndCss(view);
			expect(canvas[0] * canvas[1]).toBeLessThanOrEqual(10000);
			expect(canvas[0] / canvas[1]).toBeCloseTo(css[0] / css[1], 1);
		} finally {
			view.close();
		}
	});
});

describe("the Vue wrapper's error emit", () => {
	test("emits the element's error message when WebGPU is asked for and not there", async () => {
		const view = await open("renderer=webgpu&noGpu");
		try {
			await until(view, `window.__emitted.length > 0`, "the error emit");
			const messages = await evaluateJson<string[]>(view, `JSON.stringify(window.__emitted)`);
			expect(messages.length).toBe(1);
			expect(typeof messages[0]).toBe("string");
			expect(messages[0]?.length).toBeGreaterThan(0);
			expect(
				await evaluateJson<boolean>(
					view,
					`JSON.stringify(document.querySelector("root-interface").hasAttribute("failed"))`,
				),
			).toBe(true);
		} finally {
			view.close();
		}
	});
});
