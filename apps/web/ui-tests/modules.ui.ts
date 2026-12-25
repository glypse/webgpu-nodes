/**
 * The layout engine and the code printer are WebAssembly modules apart from the core: the
 * editor's start fetches neither, the browser's idle time does, and a layout asked for before
 * that fetches the engine and not the printer.
 */
import { afterAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import {
	absorbFirstReload,
	chromeBackend,
	evaluateJson,
	startPreview,
	waitFor,
	waitForJson,
} from "./harness";

setDefaultTimeout(60_000);

const preview = await startPreview();
const views: Bun.WebView[] = [];
afterAll(() => {
	for (const view of views) view.close();
	return preview.stop();
});

const LAYOUT_ENGINE = "graph_layout_bg";
const CODE_PRINTER = "export_print_bg";

/** The editor, loaded with `before` run ahead of the page's own scripts. */
async function editorWith(before: string): Promise<Bun.WebView> {
	const view = new Bun.WebView({ width: 1400, height: 900, backend: await chromeBackend() });
	views.push(view);
	await absorbFirstReload(view, preview.origin);
	await view.cdp("Page.enable");
	await view.cdp("Page.addScriptToEvaluateOnNewDocument", { source: before });
	await view.navigate(`${preview.origin}/editor`).catch(() => undefined);
	await waitFor(view, `document.querySelectorAll(".svelte-flow__node").length > 0`, "the graph");
	return view;
}

/** Which of the two modules the page has requested so far. */
async function requested(view: Bun.WebView): Promise<{ engine: boolean; printer: boolean }> {
	const urls = await evaluateJson<string[]>(
		view,
		`JSON.stringify(performance.getEntriesByType("resource").map((e) => e.name))`,
	);
	return {
		engine: urls.some((url) => url.includes(LAYOUT_ENGINE)),
		printer: urls.some((url) => url.includes(CODE_PRINTER)),
	};
}

describe("the layout engine and the code printer", () => {
	test("are not fetched by the editor's start, nor before the idle time", async () => {
		// An idle time that never comes: nothing else may ask for them.
		const view = await editorWith(`window.requestIdleCallback = () => 0;`);
		await Bun.sleep(1500);
		expect(await requested(view)).toEqual({ engine: false, printer: false });
	});

	test("the layout engine is fetched when a layout is asked for, the printer not", async () => {
		const view = await editorWith(`window.requestIdleCallback = () => 0;`);
		const edit = await waitForJson<{ x: number; y: number }>(
			view,
			`(() => {
				const el = [...document.querySelectorAll('[role="menubar"] button')].find((e) => (e.textContent ?? "").trim() === "Edit");
				const r = el?.getBoundingClientRect();
				return r && { x: r.left + r.width / 2, y: r.top + r.height / 2 };
			})()`,
			"the Edit menu",
		);
		await view.click(edit.x, edit.y);
		const item = await waitForJson<{ x: number; y: number }>(
			view,
			`(() => {
				const el = [...document.querySelectorAll('[role="menuitem"]')].find((e) => (e.textContent ?? "").trim().startsWith("Layout graph"));
				const r = el?.getBoundingClientRect();
				return r && { x: r.left + r.width / 2, y: r.top + r.height / 2 };
			})()`,
			"Layout graph",
		);
		await view.click(item.x, item.y);
		await waitFor(
			view,
			`performance.getEntriesByType("resource").some((e) => e.name.includes(${JSON.stringify(LAYOUT_ENGINE)}))`,
			"the layout engine's request",
		);
		expect((await requested(view)).printer).toBe(false);
	});

	test("are both fetched once the browser is idle", async () => {
		const view = await editorWith("");
		await waitFor(
			view,
			`["${LAYOUT_ENGINE}", "${CODE_PRINTER}"].every((name) => performance.getEntriesByType("resource").some((e) => e.name.includes(name)))`,
			"both modules' requests",
			30_000,
		);
	});
});
