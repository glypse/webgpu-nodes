/**
 * A tracked component on someone else's page. The editor exports a Webcam feeding a Body Tracking
 * with hands (the export's zip, made by `componentZip`), its files are served from one origin with
 * CORS, and the page that holds the element is on another origin, with no policy. Chrome's fake
 * camera plays MediaPipe's test picture, so no camera of the machine is opened.
 *
 * - The tip of the right index finger is where the picture shows it, within 12 px, and every
 *   address the page and its worker ask for is one of the component's files. Nothing reaches
 *   `odml.pa.googleapis.com` (the listener counts 0 connections), also after the element is removed,
 *   and the camera and the worker end with it.
 *
 * No worker without its guard runs here: Chrome is proven to send the metrics host to the listener
 * with a name of the test's own before any tracking starts. That an unguarded worker does report is
 * `tracking-privacy.ui.ts`'s to show.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { until } from "./export-page";
import {
	absorbFirstReload,
	chromeBackend,
	evaluateJson,
	openEditor,
	type Preview,
	startPreview,
} from "./harness";
import {
	type Component,
	exportZip,
	METRICS_HOST,
	type MetricsListener,
	metricsListener,
	openElement,
	type Page,
	serveComponent,
	servePage,
	TAG,
	unpack,
	untilTip,
} from "./tracking-export-page";
import { expectedPlace, fixturePicture, letterboxed, tracked, upload } from "./tracking-page";

setDefaultTimeout(240_000);

/** The clip: the picture fitted to the left of 640 by 480, as a JPEG, repeated. */
const CLIP_FRAMES = 30;

let preview: Preview | undefined;
let editor: Bun.WebView | undefined;
let metrics: MetricsListener | undefined;
/** The clip's folder: Chrome's fake camera reads it for the whole file. */
let clipFile: string | undefined;
/** The component's files, by their paths in the zip. */
let files = new Map<string, Uint8Array<ArrayBuffer>>();

beforeAll(async () => {
	// The flags name the clip before any browser starts: a browser started without them would share
	// its profile and hand the window to the next one, which then has no fake camera.
	const clipDir = mkdtempSync(join(tmpdir(), "tracking-export-clip-"));
	const clip = join(clipDir, "pointing-up.mjpeg");
	metrics = metricsListener();
	process.env.WGN_CHROME_FLAGS = `--use-fake-device-for-media-stream --use-fake-ui-for-media-stream --use-file-for-fake-video-capture=${clip} ${metrics.flag}`;
	await metrics.prove();
	preview = await startPreview();
	const made = await letterboxed(
		await fixturePicture("mediapipe-pointing-up.jpg"),
		preview.origin,
	);
	writeFileSync(
		clip,
		Buffer.concat(Array.from({ length: CLIP_FRAMES }, () => Buffer.from(made.left, "base64"))),
	);
	editor = await openEditor(preview.origin, { renderer: "webgl2" }, "/editor?test-handles");
	await upload(editor, await tracked("on"));
	const zip = await exportZip(editor, {
		tag: TAG,
		renderers: ["webgl2"],
		language: "javascript",
		mode: "inline",
		framework: null,
		touch: "scroll",
	});
	files = await unpack(zip);
	clipFile = clipDir;
});

afterAll(async () => {
	editor?.close();
	await preview?.stop();
	metrics?.stop();
	if (clipFile) rmSync(clipFile, { recursive: true, force: true });
});

/** Every address the page and its worker asked for, and every request the component got. */
async function askedOf(view: Bun.WebView, component: Component) {
	const asked = await evaluateJson<string[]>(view, `JSON.stringify(window.__asked)`);
	const pages = await evaluateJson<string[]>(
		view,
		`JSON.stringify(performance.getEntriesByType("resource").map((entry) => entry.name))`,
	);
	const own = new Set([...files.keys()].map((path) => `${component.origin}/${path}`));
	return { asked, pages, own };
}

async function run(component: Component, page: Page) {
	const view = await openElement(page);
	try {
		await untilTip(view, expectedPlace(true), "the index tip, mirrored");
		// Past the first report: MediaPipe's 60 s timer is capped at 500 ms by the prefix.
		await Bun.sleep(2000);
		return {
			view,
			connections: metrics?.connections(),
			...(await askedOf(view, component)),
		};
	} catch (error) {
		view.close();
		throw error;
	}
}

describe("a tracked component on another origin, with no policy", () => {
	test(`the tip is where the camera sees it, and nothing reaches ${METRICS_HOST}`, async () => {
		const component = serveComponent(files);
		const page = servePage(component.origin);
		try {
			const { view, connections, asked, pages, own } = await run(component, page);
			try {
				expect(connections).toBe(0);
				expect(asked.length).toBeGreaterThan(0);
				for (const address of asked) expect(own.has(address)).toBe(true);
				for (const path of component.requests) expect(files.has(path)).toBe(true);
				for (const address of pages) {
					expect(address === `${page.origin}/` || own.has(address)).toBe(true);
				}
				expect(
					await evaluateJson<unknown[]>(view, `JSON.stringify(window.__events)`),
				).toEqual([]);

				await view.evaluate(`document.querySelector(${JSON.stringify(TAG)}).remove()`);
				await Bun.sleep(1500);
				expect(metrics?.connections()).toBe(0);
				expect(
					await evaluateJson<number>(view, `JSON.stringify(window.__workersAlive)`),
				).toBe(0);
			} finally {
				view.close();
			}
		} finally {
			await component.stop();
			await page.stop();
		}
	});
});

describe("the component's camera and worker follow the element", () => {
	test("paused, scrolled away and removed they end; played again, and in view, they start", async () => {
		const component = serveComponent(files);
		const page = servePage(component.origin);
		const view = await openElement(page, { spacer: true });
		const counts = () =>
			evaluateJson<{ alive: number; open: number }>(
				view,
				`JSON.stringify({ alive: window.__workersAlive, open: window.__open() })`,
			);
		const element = `document.querySelector(${JSON.stringify(TAG)})`;
		const untilCounts = async (alive: number, open: number, what: string) => {
			const deadline = Date.now() + 30_000;
			let last = await counts();
			while (Date.now() < deadline && (last.alive !== alive || last.open !== open)) {
				await Bun.sleep(100);
				last = await counts();
			}
			expect({ what, ...last }).toEqual({ what, alive, open });
		};
		try {
			// Below the fold: the element runs neither its camera nor its worker.
			await Bun.sleep(1500);
			await untilCounts(0, 0, "out of view");

			await view.evaluate(`${element}.scrollIntoView()`);
			await untilTip(view, expectedPlace(true), "the tip once in view");
			await untilCounts(1, 1, "in view");

			await view.evaluate(`${element}.pause()`);
			await untilCounts(0, 0, "paused");

			await view.evaluate(`${element}.play()`);
			await untilTip(view, expectedPlace(true), "the tip once played again");
			await untilCounts(1, 1, "played again");

			await view.evaluate(`window.scrollTo(0, 0)`);
			await untilCounts(0, 0, "scrolled away");

			await view.evaluate(`${element}.scrollIntoView()`);
			await untilCounts(1, 1, "scrolled back");

			await view.evaluate(`${element}.remove()`);
			await untilCounts(0, 0, "removed");
			expect(metrics?.connections()).toBe(0);
		} finally {
			view.close();
			await component.stop();
			await page.stop();
		}
	});
});

describe("the same component twice on a page", () => {
	test("both follow the hand; removing one leaves the other running, and its camera", async () => {
		const component = serveComponent(files);
		const page = servePage(component.origin);
		// Both elements are in view: a view tall enough for the two, each read by its own index.
		const view = new Bun.WebView({
			width: 800,
			height: 1000,
			backend: await chromeBackend(),
		});
		const counts = () =>
			evaluateJson<{ alive: number; open: number }>(
				view,
				`JSON.stringify({ alive: window.__workersAlive, open: window.__open() })`,
			);
		const first = `${TAG}[data-index="0"]`;
		const second = `${TAG}[data-index="1"]`;
		try {
			await absorbFirstReload(view, page.origin);
			await view.navigate(page.address({ tag: TAG, count: 2 }));
			await until(
				view,
				`[...document.querySelectorAll(${JSON.stringify(TAG)})].every((el) => el.drawnWith !== undefined)`,
				"both elements to draw",
			);
			await untilTip(view, expectedPlace(true), "the first element's tip", first);
			await untilTip(view, expectedPlace(true), "the second element's tip", second);
			// Each element runs its own tracker and worker; the page's camera is one stream for both.
			expect(await counts()).toEqual({ alive: 2, open: 1 });

			await view.evaluate(`document.querySelector(${JSON.stringify(first)}).remove()`);
			await untilTip(view, expectedPlace(true), "the second element's tip, alone", second);
			expect(metrics?.connections()).toBe(0);
			expect(await counts()).toEqual({ alive: 1, open: 1 });

			await view.evaluate(`document.querySelector(${JSON.stringify(second)}).remove()`);
			await Bun.sleep(1000);
			expect(await counts()).toEqual({ alive: 0, open: 0 });
		} finally {
			view.close();
			await component.stop();
			await page.stop();
		}
	});
});
