/**
 * An exported project drawn by the Custom Element base class, on each backend.
 *
 * The export is the emitter's own output, `project.bin` and the element module, for the
 * root-interface fixture. The element loads both and `player-core.wasm` itself; the page only
 * bundles the element and serves the files. The page reads back the element's centre pixel.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import { served, serveExportPage } from "./export-page";
import { absorbFirstReload, chromeBackend, evaluateJson } from "./harness";

setDefaultTimeout(60_000);

/** The pixel an sRGB value of linear `x` encodes to, as 8 bits. */
function srgb(x: number): number {
	const e = x <= 0.0031308 ? 12.92 * x : 1.055 * x ** (1 / 2.4) - 0.055;
	return Math.round(Math.min(1, Math.max(0, e)) * 255);
}

const { origin, stop } = await serveExportPage();
afterAll(stop);

/** Whether this browser gives WebGPU an adapter. The pinned build does on Linux, not on macOS (see `chromium.ts`). */
async function probeWebGpu(): Promise<boolean> {
	const view = new Bun.WebView({ width: 200, height: 200, backend: await chromeBackend() });
	try {
		await absorbFirstReload(view, origin);
		await view.navigate(`${origin}/?renderer=webgl2`);
		return (
			(await view.evaluate(
				`(async () => { if (!navigator.gpu) return false; return (await navigator.gpu.requestAdapter()) !== null; })()`,
			)) === true
		);
	} finally {
		view.close();
	}
}

// Decided before the suites are declared: which of them can run here.
const WEBGPU = await probeWebGpu();

/**
 * The centre pixel of the element's canvas, copied into a 2D canvas; null until it's sized.
 *
 * Copied in an animation frame, after the element's draw (its loop asked for that frame
 * first): Chrome on Linux copies a WebGPU canvas blank once its frame has been presented.
 */
const CENTRE = `new Promise((resolve) => requestAnimationFrame(() => {
	const canvas = document.querySelector("root-interface").shadowRoot.querySelector("canvas");
	if (!canvas.width) return resolve(JSON.stringify(null));
	const copy = document.createElement("canvas");
	copy.width = canvas.width;
	copy.height = canvas.height;
	const context = copy.getContext("2d", { willReadFrequently: true });
	context.drawImage(canvas, 0, 0);
	const { data } = context.getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1);
	resolve(JSON.stringify([...data]));
}))`;

/** Polls until `condition` (a page expression) holds, or fails with `what`. */
async function until(view: Bun.WebView, condition: string, what: string, timeoutMs = 15_000) {
	const deadline = Date.now() + timeoutMs;
	while (Date.now() < deadline) {
		const holds = await view.evaluate(
			`(() => { try { return Boolean(${condition}); } catch { return false; } })()`,
		);
		if (holds === true) return;
		await Bun.sleep(50);
	}
	const errors = await evaluateJson<string[]>(view, `JSON.stringify(window.__errors ?? [])`);
	throw new Error(`timed out waiting for ${what}; error events: ${JSON.stringify(errors)}`);
}

/** Waits until the element has drawn with a renderer or failed; resolves to the renderer, or undefined. */
async function settle(view: Bun.WebView): Promise<string | undefined> {
	await until(
		view,
		`document.querySelector("root-interface").drawnWith !== undefined || document.querySelector("root-interface").hasAttribute("failed")`,
		"the element to draw or fail",
	);
	return (
		(await evaluateJson<string | null>(
			view,
			`JSON.stringify(document.querySelector("root-interface").drawnWith ?? null)`,
		)) ?? undefined
	);
}

/** Opens the page for `renderer` in a view of its own, and waits for the element to settle. */
async function open(
	renderer: string,
): Promise<{ view: Bun.WebView; drawnWith: string | undefined }> {
	const view = new Bun.WebView({ width: 800, height: 600, backend: await chromeBackend() });
	await absorbFirstReload(view, origin);
	await view.navigate(`${origin}/?renderer=${renderer}`);
	return { view, drawnWith: await settle(view) };
}

async function centre(view: Bun.WebView): Promise<number[] | null> {
	return evaluateJson<number[] | null>(view, CENTRE);
}

/** Waits until the centre pixel's channels are `expected`, within 3 of 255. */
async function untilPixel(view: Bun.WebView, expected: readonly number[], what: string) {
	const deadline = Date.now() + 15_000;
	let last: number[] | null = null;
	while (Date.now() < deadline) {
		last = await centre(view);
		if (last && expected.every((v, i) => Math.abs((last?.[i] ?? -999) - v) <= 3)) return;
		await Bun.sleep(50);
	}
	throw new Error(
		`${what}: the centre pixel is ${JSON.stringify(last)}, expected ${expected.join(",")}`,
	);
}

/**
 * The drawing checks, on a page that drew with `expected`. The root's output
 * is tint (1, 0.5, 0.25) times gain, which the canvas encodes as sRGB.
 */
function drawingChecks(renderer: string, expected: string) {
	describe(`an exported project drawn with ${expected} (renderer="${renderer}")`, () => {
		let view: Bun.WebView;

		beforeAll(async () => {
			const opened = await open(renderer);
			view = opened.view;
			expect(opened.drawnWith).toBe(expected);
		});

		afterAll(() => {
			view.close();
		});

		test("draws the root's output, with a scalar prop from its attribute", async () => {
			await untilPixel(view, [srgb(0.5), srgb(0.25), srgb(0.125), 255], "the attribute gain");
		});

		test("a live prop written as a property redraws the frame", async () => {
			await view.evaluate(`document.querySelector("root-interface").gain = 1`);
			await untilPixel(view, [srgb(1), srgb(0.5), srgb(0.25), 255], "the gain property");
			await view.evaluate(`document.querySelector("root-interface").tint = [0, 1, 0]`);
			await untilPixel(view, [0, 255, 0, 255], "the tint property");
		});

		test("reflects a scalar prop to its attribute and back", async () => {
			await view.evaluate(`document.querySelector("root-interface").gain = 0.5`);
			expect(
				await evaluateJson<string | null>(
					view,
					`JSON.stringify(document.querySelector("root-interface").getAttribute("gain"))`,
				),
			).toBe("0.5");
			await view.evaluate(
				`document.querySelector("root-interface").setAttribute("gain", "1")`,
			);
			expect(
				await evaluateJson<number>(
					view,
					`JSON.stringify(document.querySelector("root-interface").gain)`,
				),
			).toBe(1);
		});

		test("reads a scalar prop set as text, as frameworks set attributes", async () => {
			await view.evaluate(`document.querySelector("root-interface").gain = "0.25"`);
			expect(
				await evaluateJson<number>(
					view,
					`JSON.stringify(document.querySelector("root-interface").gain)`,
				),
			).toBe(0.25);
		});

		test("refuses a value of the wrong shape, and writes to a compiled prop", async () => {
			const refused = await evaluateJson<string[]>(
				view,
				`JSON.stringify((() => {
					const el = document.querySelector("root-interface");
					const names = [];
					try { el.tint = [1, 2]; } catch (error) { names.push(error.name); }
					try { (() => { "use strict"; el.mode = 0; })(); } catch (error) { names.push(error.name); }
					return names;
				})())`,
			);
			expect(refused).toEqual(["TypeError", "TypeError"]);
		});

		test("stops drawing when disconnected, draws again when reconnected, and raises no error", async () => {
			await view.evaluate(`(() => {
				const el = document.querySelector("root-interface");
				window.__el = el;
				window.__parent = el.parentNode;
				window.__next = el.nextSibling;
				el.remove();
			})()`);
			expect(
				await evaluateJson<boolean>(
					view,
					`JSON.stringify(window.__el.drawnWith === undefined)`,
				),
			).toBe(true);
			await view.evaluate(`window.__parent.insertBefore(window.__el, window.__next)`);
			await until(
				view,
				`document.querySelector("root-interface").drawnWith === ${JSON.stringify(expected)}`,
				`the element drawing with ${expected} again`,
			);
			expect(await evaluateJson<string[]>(view, `JSON.stringify(window.__errors)`)).toEqual(
				[],
			);
		});
	});
}

drawingChecks("webgl2", "webgl2");

if (WEBGPU) {
	drawingChecks("webgpu", "webgpu");
} else {
	describe("an exported project asked for WebGPU, where there's no adapter", () => {
		test("raises an error event and shows the element's children", async () => {
			const { view, drawnWith } = await open("webgpu");
			try {
				expect(drawnWith).toBeUndefined();
				const messages = await evaluateJson<string[]>(
					view,
					`JSON.stringify(window.__errors)`,
				);
				expect(messages.length).toBe(1);
				const shown = await evaluateJson<string>(
					view,
					`JSON.stringify(getComputedStyle(document.querySelector("root-interface").shadowRoot.querySelector("slot")).display)`,
				);
				expect(shown).toBe("block");
			} finally {
				view.close();
			}
		});
	});
}

describe("renderer auto", () => {
	test(`takes ${WEBGPU ? "WebGPU" : "WebGL 2"}, the first the browser can draw with`, async () => {
		const { view, drawnWith } = await open("auto");
		try {
			expect(drawnWith).toBe(WEBGPU ? "webgpu" : "webgl2");
		} finally {
			view.close();
		}
	});
});

describe("an export of a newer format major version", () => {
	test("is refused with an error event, and the element shows its children", async () => {
		served.newerFormat = true;
		const view = new Bun.WebView({ width: 800, height: 600, backend: await chromeBackend() });
		try {
			await absorbFirstReload(view, origin);
			await view.navigate(`${origin}/?renderer=webgl2`);
			await until(
				view,
				`document.querySelector("root-interface").hasAttribute("failed")`,
				"the element to fail",
			);
			const messages = await evaluateJson<string[]>(view, `JSON.stringify(window.__errors)`);
			expect(messages.length).toBe(1);
			expect(messages[0]).toContain("newer version");
			expect(
				await evaluateJson<string>(
					view,
					`JSON.stringify(getComputedStyle(document.querySelector("root-interface").shadowRoot.querySelector("slot")).display)`,
				),
			).toBe("block");
		} finally {
			served.newerFormat = false;
			view.close();
		}
	});
});
