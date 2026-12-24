/**
 * An exported project drawn by the Custom Element base class, on each backend.
 *
 * The export is the emitter's own output, `project.bin` and the element module, for the
 * root-interface fixture. The element loads both and `player-core.wasm` itself; the page only
 * bundles the element and serves the files. The page reads back the element's centre pixel.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import { probeWebGpu, served, serveExportPage, srgb, until, untilPixel } from "./export-page";
import { absorbFirstReload, chromeBackend, evaluateJson } from "./harness";

setDefaultTimeout(60_000);

const { origin, stop } = await serveExportPage();
afterAll(stop);

// Decided before the suites are declared: which of them can run here.
const WEBGPU = await probeWebGpu(origin, "/?renderer=webgl2");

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

/**
 * Opens the page for `renderer` in a view of its own, and waits for the element to settle.
 * The page's `console.error` calls are pushed to `consoleErrors`, when given.
 */
async function open(
	renderer: string,
	consoleErrors?: string[],
): Promise<{ view: Bun.WebView; drawnWith: string | undefined }> {
	const view = new Bun.WebView({
		width: 800,
		height: 600,
		backend: await chromeBackend(),
		console: (type, ...args) => {
			if (type === "error") consoleErrors?.push(args.map(String).join(" "));
		},
	});
	await absorbFirstReload(view, origin);
	await view.navigate(`${origin}/?renderer=${renderer}`);
	return { view, drawnWith: await settle(view) };
}

/**
 * Counts what the page does on the GPU from now on, in `window.__work`: the
 * queue's submits under WebGPU, the draw and clear calls under WebGL 2.
 */
const COUNT_WORK = `(() => {
	window.__work = 0;
	if (window.__workCounted) return;
	window.__workCounted = true;
	if (typeof GPUQueue !== "undefined") {
		const submit = GPUQueue.prototype.submit;
		GPUQueue.prototype.submit = function (...args) {
			window.__work += 1;
			return submit.apply(this, args);
		};
	}
	for (const name of ["drawArrays", "drawElements", "clear", "blitFramebuffer"]) {
		const original = WebGL2RenderingContext.prototype[name];
		WebGL2RenderingContext.prototype[name] = function (...args) {
			window.__work += 1;
			return original.apply(this, args);
		};
	}
})()`;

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

		test("a still keeps its picture while it plays, and after a resize, without drawing again", async () => {
			await view.evaluate(`document.querySelector("root-interface").tint = [1, 0.5, 0.25]`);
			await view.evaluate(`document.querySelector("root-interface").gain = 0.5`);
			await untilPixel(view, [srgb(0.5), srgb(0.25), srgb(0.125), 255], "the still");
			await view.evaluate(COUNT_WORK);
			await Bun.sleep(1000);
			const playing = await evaluateJson<number>(view, `JSON.stringify(window.__work)`);
			await untilPixel(
				view,
				[srgb(0.5), srgb(0.25), srgb(0.125), 255],
				"the still after a second",
			);
			await view.evaluate(`document.querySelector("root-interface").style.width = "400px"`);
			await untilPixel(
				view,
				[srgb(0.5), srgb(0.25), srgb(0.125), 255],
				"the still after a resize",
			);
			await view.evaluate(COUNT_WORK);
			await Bun.sleep(1000);
			const resized = await evaluateJson<number>(view, `JSON.stringify(window.__work)`);
			// Work a second on the page: a still presents once after a resize, not every frame.
			expect(playing).toBeLessThanOrEqual(5);
			expect(resized).toBeLessThanOrEqual(5);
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

/**
 * Sets `renderer` on the connected element, and waits until it draws with `drawn` or fails. The
 * element can't present through a canvas that already has the other context type.
 */
async function switchRenderer(view: Bun.WebView, renderer: string, drawn: string): Promise<void> {
	await view.evaluate(
		`document.querySelector("root-interface").setAttribute("renderer", ${JSON.stringify(renderer)})`,
	);
	await until(
		view,
		`document.querySelector("root-interface").drawnWith === ${JSON.stringify(drawn)} || document.querySelector("root-interface").hasAttribute("failed")`,
		`the element to draw with ${drawn} or fail`,
	);
}

/** The element has drawn with `expected`, without failing, an error event or a console error, and shows the root's output. */
async function expectDrawsWith(
	view: Bun.WebView,
	expected: string,
	consoleErrors: string[],
): Promise<void> {
	expect(
		await evaluateJson<boolean>(
			view,
			`JSON.stringify(document.querySelector("root-interface").hasAttribute("failed"))`,
		),
	).toBe(false);
	expect(await evaluateJson<string[]>(view, `JSON.stringify(window.__errors)`)).toEqual([]);
	expect(consoleErrors).toEqual([]);
	expect(
		await evaluateJson<string | null>(
			view,
			`JSON.stringify(document.querySelector("root-interface").drawnWith ?? null)`,
		),
	).toBe(expected);
	await untilPixel(
		view,
		[srgb(0.5), srgb(0.25), srgb(0.125), 255],
		`the output drawn with ${expected}`,
	);
}

describe("changing the renderer of a connected element that is drawing", () => {
	if (WEBGPU) {
		test("from WebGPU to WebGL 2 draws again with WebGL 2", async () => {
			const consoleErrors: string[] = [];
			const { view, drawnWith } = await open("webgpu", consoleErrors);
			try {
				expect(drawnWith).toBe("webgpu");
				await switchRenderer(view, "webgl2", "webgl2");
				await expectDrawsWith(view, "webgl2", consoleErrors);
			} finally {
				view.close();
			}
		});

		test("from WebGL 2 to WebGPU draws again with WebGPU", async () => {
			const consoleErrors: string[] = [];
			const { view, drawnWith } = await open("webgl2", consoleErrors);
			try {
				expect(drawnWith).toBe("webgl2");
				await switchRenderer(view, "webgpu", "webgpu");
				await expectDrawsWith(view, "webgpu", consoleErrors);
			} finally {
				view.close();
			}
		});
	}

	test("from auto to WebGL 2 and back to auto draws with each renderer in turn", async () => {
		const consoleErrors: string[] = [];
		const { view, drawnWith } = await open("auto", consoleErrors);
		try {
			expect(drawnWith).toBe(WEBGPU ? "webgpu" : "webgl2");
			await switchRenderer(view, "webgl2", "webgl2");
			await expectDrawsWith(view, "webgl2", consoleErrors);
			const auto = WEBGPU ? "webgpu" : "webgl2";
			await switchRenderer(view, "auto", auto);
			await expectDrawsWith(view, auto, consoleErrors);
		} finally {
			view.close();
		}
	});
});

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

/** The canvas's pixel size, as the page has it now. */
function canvasSize(view: Bun.WebView): Promise<number[]> {
	return evaluateJson<number[]>(
		view,
		`JSON.stringify((() => {
			const canvas = document.querySelector("root-interface").shadowRoot.querySelector("canvas");
			return [canvas.width, canvas.height];
		})())`,
	);
}

describe("the canvas size options", () => {
	/** Opens a WebGL 2 page and gives the element a CSS size of 200 by 100 pixels. */
	async function sized(): Promise<Bun.WebView> {
		const { view, drawnWith } = await open("webgl2");
		expect(drawnWith).toBe("webgl2");
		await view.evaluate(`(() => {
			const el = document.querySelector("root-interface");
			el.style.width = "200px";
			el.style.height = "100px";
		})()`);
		return view;
	}

	test("pixel-ratio draws at that ratio, and reflects to its attribute", async () => {
		const view = await sized();
		try {
			await view.evaluate(
				`document.querySelector("root-interface").setAttribute("pixel-ratio", "0.5")`,
			);
			expect(await canvasSize(view)).toEqual([100, 50]);
			await view.evaluate(`document.querySelector("root-interface").pixelRatio = 1`);
			expect(await canvasSize(view)).toEqual([200, 100]);
			expect(
				await evaluateJson<string | null>(
					view,
					`JSON.stringify(document.querySelector("root-interface").getAttribute("pixel-ratio"))`,
				),
			).toBe("1");
		} finally {
			view.close();
		}
	});

	test("max-pixels shrinks both sides by one factor to fit, and no limit removes it", async () => {
		const view = await sized();
		try {
			await view.evaluate(`(() => {
				const el = document.querySelector("root-interface");
				el.setAttribute("pixel-ratio", "1");
				el.setAttribute("max-pixels", "5000");
			})()`);
			expect(await canvasSize(view)).toEqual([100, 50]);
			await view.evaluate(`document.querySelector("root-interface").maxPixels = undefined`);
			expect(await canvasSize(view)).toEqual([200, 100]);
		} finally {
			view.close();
		}
	});

	test("both options apply the ratio first, then the shrink", async () => {
		const view = await sized();
		try {
			await view.evaluate(`(() => {
				const el = document.querySelector("root-interface");
				el.pixelRatio = 2;
				el.maxPixels = 20000;
			})()`);
			// 400 by 200 is 80000 pixels: a factor of 0.5 brings it to 20000, back to 200 by 100 CSS pixels.
			expect(await canvasSize(view)).toEqual([200, 100]);
		} finally {
			view.close();
		}
	});

	test("a change while drawing redraws the same output at the new size", async () => {
		const view = await sized();
		try {
			await untilPixel(view, [srgb(0.5), srgb(0.25), srgb(0.125), 255], "the drawn output");
			await view.evaluate(`document.querySelector("root-interface").pixelRatio = 0.5`);
			expect(await canvasSize(view)).toEqual([100, 50]);
			await untilPixel(view, [srgb(0.5), srgb(0.25), srgb(0.125), 255], "the output at 0.5");
		} finally {
			view.close();
		}
	});

	test("a value that isn't a positive number is the device's", async () => {
		const view = await sized();
		try {
			const device = await evaluateJson<number[]>(
				view,
				`JSON.stringify([200, 100].map((side) => Math.round(side * (globalThis.devicePixelRatio || 1))))`,
			);
			for (const value of ["abc", "0", "-2", ""]) {
				await view.evaluate(`(() => {
					const el = document.querySelector("root-interface");
					el.setAttribute("pixel-ratio", ${JSON.stringify(value)});
				})()`);
				expect(await canvasSize(view)).toEqual(device);
			}
			expect(
				await evaluateJson<boolean>(
					view,
					`JSON.stringify(document.querySelector("root-interface").pixelRatio === undefined)`,
				),
			).toBe(true);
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
