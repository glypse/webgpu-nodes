import { join } from "node:path";

import { ensureChromium } from "./chromium";

const webRoot = join(import.meta.dir, "..");

/**
 * Serves the built app with `vite preview` on a free port. The Nx target
 * builds first, so the preview serves what the build produced.
 */
export async function startPreview(): Promise<{ origin: string; stop: () => void }> {
	const port = await freePort();
	const origin = `http://127.0.0.1:${String(port)}`;
	const server = Bun.spawn(
		[
			"bun",
			"--bun",
			"vite",
			"preview",
			"--host",
			"127.0.0.1",
			"--port",
			String(port),
			"--strictPort",
		],
		{ cwd: webRoot, stdin: "ignore", stdout: "pipe", stderr: "pipe" },
	);
	await readUntil([server.stdout, server.stderr], "Local:", () => server.exitCode !== null);
	return {
		origin,
		stop: () => {
			server.kill();
		},
	};
}

async function freePort(): Promise<number> {
	const probe = Bun.serve({ port: 0, fetch: () => new Response("") });
	const port = probe.port;
	await probe.stop(true);
	if (port === undefined) throw new Error("the probe server has no port");
	return port;
}

// Nx forces colours on the preview's output, which would split the marker.
// eslint-disable-next-line no-control-regex -- matches the escape character of SGR colour codes
const ANSI = /\x1b\[[0-9;]*m/g;

/**
 * Resolves as soon as `marker` appears in any of the streams. Rejects if the
 * process exits first, with what it printed.
 */
function readUntil(
	streams: ReadableStream<Uint8Array>[],
	marker: string,
	exited: () => boolean,
): Promise<void> {
	return new Promise((resolve, reject) => {
		const decoder = new TextDecoder();
		let seen = "";
		const timer = setInterval(() => {
			if (exited()) finish(new Error(`vite preview exited before it was ready:\n${seen}`));
		}, 100);
		const finish = (error?: Error) => {
			clearInterval(timer);
			if (error) reject(error);
			else resolve();
		};
		for (const stream of streams) {
			void (async () => {
				for await (const chunk of stream) {
					seen += decoder.decode(chunk, { stream: true }).replace(ANSI, "");
					if (seen.includes(marker)) {
						finish();
						return;
					}
				}
			})();
		}
	});
}

/**
 * Opens the editor in a headless browser and waits until its graph has
 * rendered.
 *
 * The Chrome backend is needed: the editor observes `device-pixel-content-box`,
 * which WebKit (Bun's default backend) doesn't support. `BUN_CHROME_PATH`
 * overrides the browser; otherwise the pinned build from `ensureChromium` is used.
 *
 * Opening a second page in the same process fails, and so does leaving the
 * editor once it has been changed (its unsaved-changes prompt can't be
 * answered headlessly). A test therefore leaves the graph as it found it, by
 * undoing its edits, and the file shares one page.
 */
export async function openEditor(origin: string): Promise<Bun.WebView> {
	const view = new Bun.WebView({
		width: 1400,
		height: 900,
		backend: await chromeBackend(),
		console: (type, ...args) => {
			if (type === "error") consoleErrors.push(args.map(String).join(" "));
		},
	});
	await absorbFirstReload(view, origin);
	await view.navigate(`${origin}/editor`);
	await waitFor(view, `document.querySelectorAll(".svelte-flow__node").length > 0`, "the graph");
	await view.evaluate(CAPTURE_ERRORS);
	return view;
}

/** `console.error` calls from the page, from the view's start, until the next `takeConsoleErrors`. */
const consoleErrors: string[] = [];

/**
 * Passing a path makes Bun ignore `BUN_CHROME_PATH`, so the variable is
 * checked here first to keep it as an override.
 */
async function chromeBackend(): Promise<"chrome" | { type: "chrome"; path: string }> {
	if (process.env.BUN_CHROME_PATH) return "chrome";
	const path = await ensureChromium();
	return path ? { type: "chrome", path } : "chrome";
}

/**
 * A freshly launched browser reloads the first http page it loads, about 1.5 s
 * in, even a static one, which would wipe the editor's state and the hooks
 * the tests install. A throwaway page takes that reload.
 */
async function absorbFirstReload(view: Bun.WebView, origin: string): Promise<void> {
	let loads = 0;
	const reloaded = new Promise<void>((resolve) => {
		view.onNavigated = () => {
			loads++;
			if (loads === 2) resolve();
		};
	});
	await view.navigate(`${origin}/`);
	// Bounded in case a browser build doesn't reload.
	await Promise.race([reloaded, Bun.sleep(5000)]);
	view.onNavigated = null;
}

/**
 * Errors reported by the page since the last call: `console.error` calls and
 * uncaught exceptions, the latter only from after the editor rendered.
 */
export async function takeConsoleErrors(view: Bun.WebView): Promise<string[]> {
	const uncaught = await evaluateJson<string[]>(
		view,
		"JSON.stringify((() => { const errors = window.__uiErrors ?? []; window.__uiErrors = []; return errors; })())",
	);
	return [...consoleErrors.splice(0), ...uncaught];
}

/**
 * Evaluates `code` in the page, which must produce a JSON string, and parses
 * it. Reports what came back otherwise, such as `undefined` from a page that
 * stopped answering.
 */
export async function evaluateJson<T>(view: Bun.WebView, code: string): Promise<T> {
	const result: unknown = await view.evaluate(code);
	if (typeof result !== "string") {
		throw new Error(
			`expected JSON from the page, got ${String(result)} for: ${code.slice(0, 120)}`,
		);
	}
	return JSON.parse(result) as T;
}

const CAPTURE_ERRORS = `(() => {
	window.__uiErrors = window.__uiErrors ?? [];
	window.addEventListener("error", (event) => window.__uiErrors.push(String(event.message)));
	window.addEventListener("unhandledrejection", (event) =>
		window.__uiErrors.push(String(event.reason)),
	);
})()`;

/**
 * Resolves once `condition` (a JavaScript expression) is true in the page.
 * Re-checked on DOM mutations and input events, so no timer drives it; the
 * timeout only bounds a failure.
 */
export async function waitFor(
	view: Bun.WebView,
	condition: string,
	what: string,
	timeoutMs = 15_000,
): Promise<void> {
	const ok = await view.evaluate(`new Promise((resolve) => {
		const holds = () => { try { return Boolean(${condition}); } catch { return false; } };
		const finish = (result) => {
			observer.disconnect();
			for (const type of EVENTS) document.removeEventListener(type, check, true);
			clearTimeout(timer);
			resolve(result);
		};
		const check = () => { if (holds()) finish(true); };
		const EVENTS = ["input", "change", "keydown", "pointerup"];
		const observer = new MutationObserver(check);
		observer.observe(document.documentElement, { subtree: true, childList: true, attributes: true, characterData: true });
		for (const type of EVENTS) document.addEventListener(type, check, true);
		const timer = setTimeout(() => finish(false), ${String(timeoutMs)});
		check();
	})`);
	if (ok !== true) throw new Error(`timed out waiting for ${what}`);
}

/** Resolves after two animation frames, so the frame that follows an edit has been drawn. */
export async function settleFrames(view: Bun.WebView): Promise<void> {
	await view.evaluate(
		"new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))",
	);
}

export async function countNodes(view: Bun.WebView, selector: string): Promise<number> {
	return Number(
		await view.evaluate(`document.querySelectorAll(${JSON.stringify(selector)}).length`),
	);
}

/** The centre of the first element matching `selector`, in viewport pixels. */
export async function centerOf(
	view: Bun.WebView,
	selector: string,
): Promise<{ x: number; y: number }> {
	const rect = await evaluateJson<{ x: number; y: number } | null>(
		view,
		`JSON.stringify((() => { const el = document.querySelector(${JSON.stringify(selector)}); if (!el) return null; const r = el.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })())`,
	);
	if (!rect) throw new Error(`no element matches ${selector}`);
	return rect;
}

/**
 * A real pointer drag between two points, through the DevTools protocol so
 * the graph sees trusted pointer events.
 */
export async function drag(
	view: Bun.WebView,
	from: { x: number; y: number },
	to: { x: number; y: number },
	steps = 12,
): Promise<void> {
	const send = (type: string, at: { x: number; y: number }, buttons: number) =>
		view.cdp("Input.dispatchMouseEvent", {
			type,
			x: at.x,
			y: at.y,
			button: "left",
			buttons,
			clickCount: 1,
		});
	await send("mouseMoved", from, 0);
	await send("mousePressed", from, 1);
	for (let i = 1; i <= steps; i++) {
		await send(
			"mouseMoved",
			{
				x: from.x + ((to.x - from.x) * i) / steps,
				y: from.y + ((to.y - from.y) * i) / steps,
			},
			1,
		);
	}
	await send("mouseReleased", to, 0);
}
