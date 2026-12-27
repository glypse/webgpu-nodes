import { afterAll, describe, expect, setDefaultTimeout, test } from "bun:test";
/**
 * The service worker isolates a page served without headers, as GitHub Pages
 * serves it: the preview runs with `WEBGPU_NODES_HEADERLESS=1`, so a page is
 * isolated only once the worker's reload has loaded it. Under a base path, the
 * worker's scope and registration follow it (`BASE_PATH=/repo` at build time).
 */
import { readdirSync } from "node:fs";
import { join } from "node:path";

import {
	absorbFirstReload,
	chromeBackend,
	evaluateJson,
	type Preview,
	startPreview,
	waitFor,
} from "./harness";

setDefaultTimeout(120_000);

process.env.WEBGPU_NODES_HEADERLESS = "1";

const BASE = process.env.BASE_PATH ?? "";
const WORKERS = join(import.meta.dir, "..", "build", "_app", "immutable", "workers");

const GRAPH = `document.querySelectorAll(".svelte-flow__node").length > 0`;

const stops: (() => void | Promise<void>)[] = [];
afterAll(async () => {
	for (const stop of stops) await stop();
});

/** A preview of its own: a worker is registered per origin, and browsers of one run share their storage, so a test that needs a first visit needs a new origin. */
async function freshPreview(): Promise<Preview> {
	const preview = await startPreview();
	stops.push(() => preview.stop());
	return preview;
}

/**
 * A view whose throwaway first page took the browser's first reload, so the
 * page under test sees only its own. `loads` counts the view's navigations
 * from then on, and `reached` resolves once there have been `n`.
 */
async function freshView(): Promise<{
	view: Bun.WebView;
	loads: () => number;
	reached: (n: number) => Promise<void>;
}> {
	const warm = Bun.serve({
		port: 0,
		fetch: () =>
			new Response("<!doctype html><title>warm</title>", {
				headers: { "content-type": "text/html" },
			}),
	});
	const view = new Bun.WebView({ width: 1400, height: 900, backend: await chromeBackend() });
	stops.push(() => {
		view.onNavigated = null;
		view.close();
		void warm.stop(true);
	});
	await absorbFirstReload(view, `http://127.0.0.1:${String(warm.port)}`);
	let count = 0;
	const waiting: { n: number; resolve: () => void }[] = [];
	view.onNavigated = () => {
		count++;
		for (const wait of waiting) if (count >= wait.n) wait.resolve();
	};
	return {
		view,
		loads: () => count,
		reached: (n) =>
			count >= n ? Promise.resolve() : new Promise((resolve) => waiting.push({ n, resolve })),
	};
}

/**
 * Resolves once the editor is up. A page that reloads before it starts takes
 * its wait with it, so the wait is made again on the page that follows.
 */
async function editorUp(view: Bun.WebView): Promise<void> {
	const deadline = Date.now() + 60_000;
	for (;;) {
		try {
			await waitFor(view, GRAPH, "the editor", 15_000);
			return;
		} catch (error) {
			if (Date.now() > deadline) throw error;
		}
	}
}

const asset = (preview: Preview, file: string) =>
	JSON.stringify(`${preview.origin}${BASE}/_app/immutable/workers/${file}`);

/** Starts the app's module worker, which posts a message when it runs. */
const startWorker = (preview: Preview, file: string) => `new Promise((resolve, reject) => {
	const worker = new Worker(${asset(preview, file)}, { type: "module" });
	worker.onmessage = (event) => resolve(event.data);
	worker.onerror = () => reject(new Error("the worker failed to start"));
})`;

describe("the service worker's isolation", () => {
	test("a first visit reloads once into an isolated page, a second visit doesn't", async () => {
		const preview = await freshPreview();
		const { view, loads, reached } = await freshView();
		await view.navigate(`${preview.origin}${BASE}/editor`);
		await reached(2);
		await editorUp(view);
		expect(await view.evaluate("globalThis.crossOriginIsolated")).toBe(true);
		expect(await view.evaluate("navigator.serviceWorker.controller !== null")).toBe(true);
		expect(await view.evaluate("performance.getEntriesByType('navigation')[0].type")).toBe(
			"reload",
		);
		// The editor is up, so the start of the page, where a reload would be decided, is over.
		expect(loads()).toBe(2);
		// The worker caches nothing, so no page outlives a release.
		expect(await view.evaluate("caches.keys().then((keys) => keys.length)")).toBe(0);

		await view.navigate(`${preview.origin}${BASE}/editor`);
		await waitFor(view, GRAPH, "the editor on the second visit");
		expect(await view.evaluate("globalThis.crossOriginIsolated")).toBe(true);
		expect(await view.evaluate("performance.getEntriesByType('navigation')[0].type")).toBe(
			"navigate",
		);
		expect(loads()).toBe(3);
	});

	test("a hard reload, and a browser that bypasses workers, reload once and don't loop", async () => {
		const preview = await freshPreview();
		const { view, loads } = await freshView();
		const editor = `${preview.origin}${BASE}/editor`;
		await view.navigate(editor);
		await editorUp(view);
		expect(loads()).toBe(2);

		// A hard reload comes uncontrolled with its worker active, so no control change follows.
		await view.cdp("Page.reload", { ignoreCache: true });
		await editorUp(view);
		expect(await view.evaluate("globalThis.crossOriginIsolated")).toBe(true);
		expect(await view.evaluate("navigator.serviceWorker.controller !== null")).toBe(true);
		expect(loads()).toBe(4);

		// Every load bypasses the worker: one reload is tried, which leaves the mark, and the app starts as it is.
		await view.cdp("Network.enable");
		await view.cdp("Network.setBypassServiceWorker", { bypass: true });

		await view.navigate(editor);
		await editorUp(view);
		expect(await view.evaluate("globalThis.crossOriginIsolated")).toBe(false);
		// The mark is only set by a page that reloads, and only a page that finds it starts the app unisolated.
		expect(await view.evaluate("sessionStorage.getItem('webgpu-nodes:isolation-reload')")).toBe(
			"1",
		);
	});

	test("the app's workers start and answer on the isolated page", async () => {
		const files = readdirSync(WORKERS);
		const analysis = files.find((file) => file.startsWith("analysis.worker-"));
		const cpu = files.find((file) => file.startsWith("cpu-reference.worker-"));
		const worklet = files.find((file) => file.startsWith("live-worklet-"));
		if (!analysis || !cpu || !worklet) throw new Error(`workers missing from ${WORKERS}`);

		const preview = await freshPreview();
		const { view, reached } = await freshView();
		await view.navigate(`${preview.origin}${BASE}/editor`);
		await reached(2);
		await editorUp(view);
		expect(await view.evaluate(startWorker(preview, analysis))).toBe("ready");
		expect(await view.evaluate(startWorker(preview, cpu))).toBeDefined();
		expect(
			await view.evaluate(
				`new OfflineAudioContext(1, 1, 48000).audioWorklet.addModule(${asset(preview, worklet)}).then(() => "loaded")`,
			),
		).toBe("loaded");
	});

	test("a refused registration still gives a working editor and says why live input is off", async () => {
		const preview = await freshPreview();
		const { view, loads } = await freshView();
		await view.cdp("Page.enable");
		await view.cdp("Page.addScriptToEvaluateOnNewDocument", {
			source: `Object.defineProperty(ServiceWorkerContainer.prototype, "register", {
				value: () => Promise.reject(new DOMException("refused", "SecurityError")),
			})`,
		});
		await view.navigate(`${preview.origin}${BASE}/editor`);
		await waitFor(view, GRAPH, "the editor without a worker");
		expect(await view.evaluate("globalThis.crossOriginIsolated")).toBe(false);
		expect(loads()).toBe(1);

		await view.navigate(`${preview.origin}${BASE}/live-tests`);
		await waitFor(
			view,
			`document.querySelector("#result")?.textContent.includes("unavailable")`,
			"the notice",
		);
		const notice = await evaluateJson<string>(
			view,
			`JSON.stringify(document.querySelector("#result").textContent)`,
		);
		expect(notice).toContain("service worker couldn't isolate it");
		expect(loads()).toBe(2);
	});
});
