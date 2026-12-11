/**
 * Many exported elements on one page, drawn by the page host: one WebGL 2 context for all of
 * them, each element drawing its own colour, none losing its context, and the host freed when
 * the last element leaves. Frame costs are printed, measured in the test browser: on macOS its
 * WebGL 2 is SwiftShader, so they are not representative of a GPU.
 */
import { afterAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import { pinnedRenderer } from "./chromium";
import { serveExportPage } from "./export-page";
import { absorbFirstReload, chromeBackend, evaluateJson } from "./harness";

setDefaultTimeout(120_000);

const { origin, stop } = await serveExportPage();
afterAll(stop);

const COUNT = 20;

/** The 8-bit sRGB encoding of a linear value. */
function srgb(x: number): number {
	const e = x <= 0.0031308 ? 12.92 * x : 1.055 * x ** (1 / 2.4) - 0.055;
	return Math.round(Math.min(1, Math.max(0, e)) * 255);
}

/** The gain of element `i` of `count` on the bare page, as it's written to the attribute. */
function gainOf(i: number, count: number): number {
	return count === 1 ? 0.5 : Number(((i + 1) / (count + 1)).toFixed(4));
}

/** The centre pixel the root draws: its output is tint (1, 0.5, 0.25) times gain. */
function expectedPixel(i: number, count: number): number[] {
	const gain = gainOf(i, count);
	return [srgb(gain), srgb(gain * 0.5), srgb(gain * 0.25), 255];
}

/** Each element's index on the page and centre pixel, copied into a 2D canvas; null until it's sized. */
const CENTRES = `JSON.stringify([...document.querySelectorAll("root-interface")].map((el) => {
	const canvas = el.shadowRoot.querySelector("canvas");
	const index = Number(el.dataset.index);
	if (!canvas.width) return { index, pixel: null };
	const copy = document.createElement("canvas");
	copy.width = canvas.width;
	copy.height = canvas.height;
	const context = copy.getContext("2d", { willReadFrequently: true });
	context.drawImage(canvas, 0, 0);
	return { index, pixel: [...context.getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1).data] };
}))`;

/** The page host's counters, once a host exists. */
const HOST_FRAMES = `(() => {
	const key = Object.keys(globalThis).find((k) => k.startsWith("__webgpuNodesPageHost"));
	return key ? globalThis[key].framesDrawn : null;
})()`;
const HOST_KEYS = `JSON.stringify(Object.keys(globalThis).filter((k) => k.startsWith("__webgpuNodesPageHost")).length)`;

async function openPage(count: number): Promise<Bun.WebView> {
	const view = new Bun.WebView({ width: 800, height: 600, backend: await chromeBackend() });
	await absorbFirstReload(view, origin);
	await view.navigate(`${origin}/?renderer=webgl2&count=${String(count)}`);
	return view;
}

/** Polls until `condition` (a page expression) holds, or fails with what the error events said. */
async function until(view: Bun.WebView, condition: string, what: string, timeoutMs = 30_000) {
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

const ALL_DRAWN = `[...document.querySelectorAll("root-interface")].every((el) => el.drawnWith === "webgl2")`;

/** The indices of the page's elements whose centre pixel isn't the one expected for them. */
async function wrongPixels(view: Bun.WebView, count: number): Promise<number[]> {
	const centres = await evaluateJson<{ index: number; pixel: number[] | null }[]>(view, CENTRES);
	return centres
		.filter(({ index, pixel }) => {
			const expected = expectedPixel(index, count);
			return !pixel || !expected.every((v, c) => Math.abs((pixel[c] ?? -999) - v) <= 3);
		})
		.map(({ index }) => index);
}

/** Waits for every element's centre pixel to be its own colour. */
async function untilEveryPixel(view: Bun.WebView, count: number) {
	const deadline = Date.now() + 30_000;
	let wrong: number[] = [];
	while (Date.now() < deadline) {
		wrong = await wrongPixels(view, count);
		if (wrong.length === 0) return;
		await Bun.sleep(100);
	}
	throw new Error(`elements ${wrong.join(", ")} don't show their colour`);
}

async function errorsOf(view: Bun.WebView): Promise<string[]> {
	return evaluateJson<string[]>(view, `JSON.stringify(window.__errors)`);
}

describe(`${String(COUNT)} elements on one page, on WebGL 2`, () => {
	test("all draw, each its own colour, from one WebGL 2 context, with no context lost and no error", async () => {
		const view = await openPage(COUNT);
		try {
			await until(view, ALL_DRAWN, `all ${String(COUNT)} elements to draw with webgl2`);
			await untilEveryPixel(view, COUNT);
			const colours = new Set(
				Array.from({ length: COUNT }, (_, i) => expectedPixel(i, COUNT).join(",")),
			);
			expect(colours.size).toBe(COUNT);
			expect(
				await evaluateJson<number>(view, `JSON.stringify(window.__webgl2Canvases.length)`),
			).toBe(1);
			expect(await evaluateJson<number>(view, `JSON.stringify(window.__contextLosses)`)).toBe(
				0,
			);
			expect(await errorsOf(view)).toEqual([]);
			expect(
				await evaluateJson<number>(
					view,
					`JSON.stringify(document.querySelectorAll("root-interface[failed]").length)`,
				),
			).toBe(0);
		} finally {
			view.close();
		}
	});

	test("every element keeps its clock running, so each keeps drawing", async () => {
		const page = await openPage(COUNT);
		try {
			await until(page, ALL_DRAWN, "all elements to draw");
			const before = await evaluateJson<number[]>(
				page,
				`JSON.stringify([...document.querySelectorAll("root-interface")].map((el) => el.time))`,
			);
			await Bun.sleep(500);
			const after = await evaluateJson<number[]>(
				page,
				`JSON.stringify([...document.querySelectorAll("root-interface")].map((el) => el.time))`,
			);
			expect(after.length).toBe(COUNT);
			before.forEach((time, i) => {
				expect(after[i]).toBeGreaterThan(time);
			});
		} finally {
			page.close();
		}
	});

	test("the page host is freed when the last element leaves, and made again for the next", async () => {
		const page = await openPage(COUNT);
		try {
			await until(page, ALL_DRAWN, "all elements to draw");
			await untilEveryPixel(page, COUNT);
			expect(await evaluateJson<number>(page, HOST_KEYS)).toBe(1);
			await page.evaluate(`(() => {
				const els = [...document.querySelectorAll("root-interface")];
				window.__removed = els.slice(0, ${String(COUNT / 2)});
				for (const el of window.__removed) el.remove();
			})()`);
			await Bun.sleep(300);
			expect(await evaluateJson<number>(page, HOST_KEYS)).toBe(1);
			// The elements left keep drawing their colours, on the host that stays.
			expect(await wrongPixels(page, COUNT)).toEqual([]);
			await page.evaluate(`(() => {
				for (const el of [...document.querySelectorAll("root-interface")]) el.remove();
			})()`);
			expect(await evaluateJson<number>(page, HOST_KEYS)).toBe(0);
			await page.evaluate(`(() => {
				const el = document.createElement("root-interface");
				el.setAttribute("renderer", "webgl2");
				el.setAttribute("gain", "0.5");
				el.style.cssText = "display:inline-block;width:64px;height:64px";
				document.body.append(el);
			})()`);
			await until(page, ALL_DRAWN, "the element added to draw");
			expect(await evaluateJson<number>(page, HOST_KEYS)).toBe(1);
			expect(await errorsOf(page)).toEqual([]);
		} finally {
			page.close();
		}
	});

	test("a lost WebGL 2 context is made again, and every element draws again", async () => {
		const page = await openPage(COUNT);
		try {
			await until(page, ALL_DRAWN, "all elements to draw");
			await untilEveryPixel(page, COUNT);
			await page.evaluate(
				`window.__webgl2Canvases[0].getContext("webgl2").getExtension("WEBGL_lose_context").loseContext()`,
			);
			await until(
				page,
				`window.__webgl2Canvases.length === 2 && ${ALL_DRAWN}`,
				"the page to draw again on a new context",
			);
			await untilEveryPixel(page, COUNT);
			expect(await evaluateJson<number>(page, `JSON.stringify(window.__contextLosses)`)).toBe(
				1,
			);
			expect(await evaluateJson<number>(page, HOST_KEYS)).toBe(1);
		} finally {
			page.close();
		}
	});
});

/** Frames drawn per second, summed over the page's elements, measured over `ms`. */
async function drawRate(view: Bun.WebView, ms: number): Promise<number> {
	const start = await evaluateJson<number>(view, `JSON.stringify(${HOST_FRAMES})`);
	const t0 = Date.now();
	await Bun.sleep(ms);
	const end = await evaluateJson<number>(view, `JSON.stringify(${HOST_FRAMES})`);
	return ((end - start) * 1000) / (Date.now() - t0);
}

describe("frame cost of one element and of many (headless)", () => {
	for (const count of [1, COUNT]) {
		test(`${String(count)} element${count === 1 ? "" : "s"}`, async () => {
			const view = await openPage(count);
			try {
				await until(view, ALL_DRAWN, "the elements to draw");
				await Bun.sleep(500);
				const rate = await drawRate(view, 2000);
				console.log(
					JSON.stringify({
						elements: count,
						elementFramesPerSecond: Math.round(rate),
						msPerElementFrame: Number((1000 / rate).toFixed(2)),
						note: `WebGL 2 on ${process.env.BUN_CHROME_PATH ? "BUN_CHROME_PATH" : (pinnedRenderer ?? "an unpinned browser")}`,
					}),
				);
				expect(rate).toBeGreaterThan(0);
			} finally {
				view.close();
			}
		});
	}
});
