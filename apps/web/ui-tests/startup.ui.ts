/**
 * The editor's start, in a real browser: the loading shell is in the page before the app runs and
 * is gone once the editor is up, a failing WebAssembly request shows its error, the page takes the
 * stored colour mode before its first paint, the WebAssembly core is fetched once, and the other
 * routes have no shell.
 */
import { afterAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import { absorbFirstReload, chromeBackend, evaluateJson, startPreview, waitFor } from "./harness";

setDefaultTimeout(60_000);

const preview = await startPreview();
const views: Bun.WebView[] = [];
afterAll(() => {
	for (const view of views) view.close();
	return preview.stop();
});

const MODE_KEY = "mode-watcher-mode";
const CORE_WASM = "*core_wasm_bg*";

const SHELL = `document.getElementById("loading-shell")`;

/** The request a `Fetch.requestPaused` event is for. Bun types the event's listener argument as the constructor, so it's read through `unknown`. */
const requestIdOf = (event: unknown): string =>
	(event as MessageEvent<{ requestId: string }>).data.requestId;

/** A view on the origin, past the browser's first reload, with `scheme` emulated and `stored` as the stored mode. */
async function viewWith(stored: string | null, scheme: "light" | "dark"): Promise<Bun.WebView> {
	const view = new Bun.WebView({ width: 800, height: 600, backend: await chromeBackend() });
	views.push(view);
	await absorbFirstReload(view, preview.origin);
	await view.cdp("Emulation.setEmulatedMedia", {
		features: [{ name: "prefers-color-scheme", value: scheme }],
	});
	await view.evaluate(
		stored === null
			? `localStorage.removeItem(${JSON.stringify(MODE_KEY)})`
			: `localStorage.setItem(${JSON.stringify(MODE_KEY)}, ${JSON.stringify(stored)})`,
	);
	return view;
}

/**
 * Recorded before any page script runs, at DOMContentLoaded: the head script has run by then, and
 * the app's scripts only after it, so the page's colour class and shell are what the page first showed.
 */
const RECORD_START = `(() => {
	document.addEventListener("DOMContentLoaded", () => {
		const shell = document.getElementById("loading-shell");
		window.__start = {
			dark: document.documentElement.classList.contains("dark"),
			shell: shell !== null,
			apps: document.querySelectorAll(".svelte-flow__node").length,
			shellBackground: shell ? getComputedStyle(shell).backgroundColor : "",
		};
	});
})()`;

/** Lists, from before any page script runs, each change of colour mode and of the style that stops transitions. */
const RECORD_MODE = `(() => {
	const seen = (window.__mode = []);
	let dark;
	const isStop = (node) => node.nodeName === "STYLE" && node.textContent.includes("transition: none");
	new MutationObserver((records) => {
		for (const record of records) {
			for (const node of record.addedNodes) if (isStop(node)) seen.push("style added");
			for (const node of record.removedNodes) if (isStop(node)) seen.push("style removed");
			if (record.type !== "attributes") continue;
			const now = document.documentElement.classList.contains("dark");
			if (dark !== undefined && now !== dark) seen.push(now ? "dark" : "light");
			dark = now;
		}
	}).observe(document, { childList: true, subtree: true, attributes: true, attributeFilter: ["class"] });
})()`;

type StartState = { dark: boolean; shell: boolean; apps: number; shellBackground: string };

/** Navigates to `path` and resolves with the page's state at DOMContentLoaded. */
async function startOf(view: Bun.WebView, path: string): Promise<StartState> {
	await view.cdp("Page.enable");
	await view.cdp("Page.addScriptToEvaluateOnNewDocument", { source: RECORD_START });
	await view.navigate(`${preview.origin}${path}`).catch(() => undefined);
	return evaluateJson<StartState>(view, `JSON.stringify(window.__start)`);
}

describe("the loading shell", () => {
	test("is in the page before the app runs, and gone once the editor is up", async () => {
		const view = await viewWith(null, "dark");
		const start = await startOf(view, "/editor");
		expect(start.shell).toBe(true);
		expect(start.apps).toBe(0);
		await waitFor(
			view,
			`document.querySelectorAll(".svelte-flow__node").length > 0`,
			"the graph",
		);
		expect(await evaluateJson<boolean>(view, `JSON.stringify(${SHELL} === null)`)).toBe(true);
	});

	test("with the WebAssembly core's request failing, the error is shown", async () => {
		const view = await viewWith(null, "dark");
		await view.cdp("Fetch.enable", { patterns: [{ urlPattern: CORE_WASM }] });
		view.addEventListener("Fetch.requestPaused", (event) => {
			void view.cdp("Fetch.failRequest", {
				requestId: requestIdOf(event),
				errorReason: "Failed",
			});
		});
		await view.navigate(`${preview.origin}/editor`).catch(() => undefined);
		// The error page's heading is the topmost element where it's drawn: the shell is behind it.
		await waitFor(view, `document.querySelector("h1") !== null`, "the error page");
		const shown = await evaluateJson<boolean>(
			view,
			`JSON.stringify((() => {
				const heading = document.querySelector("h1");
				const box = heading.getBoundingClientRect();
				const top = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
				return heading.contains(top) && !top.closest("#loading-shell") && heading.textContent.trim().length > 0;
			})())`,
		);
		expect(shown).toBe(true);
		const shell = await evaluateJson<string>(
			view,
			`JSON.stringify(getComputedStyle(${SHELL}).visibility)`,
		);
		expect(shell).toBe("hidden");
	});

	test("takes the stored mode before its first paint", async () => {
		const cases: [string | null, "light" | "dark", boolean][] = [
			[null, "light", true],
			["system", "light", false],
			["system", "dark", true],
			["light", "dark", false],
			["dark", "light", true],
		];
		for (const [stored, scheme, dark] of cases) {
			const view = await viewWith(stored, scheme);
			const start = await startOf(view, "/editor");
			expect({ stored, scheme, dark: start.dark }).toEqual({ stored, scheme, dark });
			expect(start.shellBackground).toBe(dark ? "oklch(0.145 0 0)" : "oklch(1 0 0)");
		}
	});

	test("the style that stops transitions is only added for a change of mode, and before it", async () => {
		const view = await viewWith("dark", "dark");
		await view.cdp("Page.enable");
		await view.cdp("Page.addScriptToEvaluateOnNewDocument", { source: RECORD_MODE });
		await view.navigate(`${preview.origin}/editor`);
		await waitFor(
			view,
			`document.querySelectorAll(".svelte-flow__node").length > 0`,
			"the graph",
		);
		// Two frames on, whatever the start defers to one has run.
		await view.evaluate(
			`new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))`,
		);
		const seen = () => evaluateJson<string[]>(view, `JSON.stringify(window.__mode)`);
		expect(await seen()).toEqual([]);
		await view.evaluate(
			`window.dispatchEvent(new KeyboardEvent("keydown", { key: "m", ctrlKey: true, bubbles: true })), true`,
		);
		await waitFor(view, `window.__mode.length >= 3`, "the mode to change");
		expect(await seen()).toEqual(["style added", "light", "style removed"]);
	});

	test("the WebAssembly core is fetched once", async () => {
		const view = await viewWith(null, "dark");
		await view.navigate(`${preview.origin}/editor`);
		await waitFor(
			view,
			`document.querySelectorAll(".svelte-flow__node").length > 0`,
			"the graph",
		);
		const fetches = await evaluateJson<number>(
			view,
			`JSON.stringify(performance.getEntriesByType("resource").filter((entry) => entry.name.includes("core_wasm_bg")).length)`,
		);
		expect(fetches).toBe(1);
	});

	test("the other routes have no shell", async () => {
		const view = await viewWith(null, "dark");
		await view.navigate(`${preview.origin}/`);
		expect(await evaluateJson<boolean>(view, `JSON.stringify(${SHELL} === null)`)).toBe(true);
	});
});

describe("the loading shell's markup", () => {
	test("the editor's page carries the shell and the mode script in its head", async () => {
		const html = await (await fetch(`${preview.origin}/editor`)).text();
		const head = html.slice(0, html.indexOf("</head>"));
		expect(head).toContain("mode-init.js");
		expect(html).toContain('id="loading-shell"');
	});
});
