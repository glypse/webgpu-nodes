import { type ChildProcess, execFileSync, spawn } from "node:child_process";
import { constants } from "node:os";
import { join } from "node:path";

import { ensureChromiumLauncher } from "./chromium";

const webRoot = join(import.meta.dir, "..");

/**
 * A running `vite preview`. `stop` and `await using` end it. `startPreview`
 * also ends every preview on process exit and on SIGINT/SIGTERM/SIGHUP, so a
 * caller that forgets to stop one can't leave it running.
 */
export type Preview = {
	origin: string;
	stop: () => Promise<void>;
	[Symbol.asyncDispose]: () => Promise<void>;
};

/** Previews not yet stopped. Each is a process group leader, see `startPreview`. */
const live = new Set<ChildProcess>();
let guarded = false;

/**
 * Serves the built app with `vite preview` on a free port. The Nx target
 * builds first, so the preview serves what the build produced.
 *
 * The server is spawned as the leader of its own process group, because `bun`
 * runs vite in a `node` child: signalling the group reaches both.
 */
export async function startPreview(): Promise<Preview> {
	guard();
	const port = await freePort();
	const origin = `http://127.0.0.1:${String(port)}`;
	const child = spawn(
		process.execPath,
		[
			"--bun",
			"vite",
			"preview",
			"--host",
			"127.0.0.1",
			"--port",
			String(port),
			"--strictPort",
			// Vite refuses a second preview of the project while one runs. UI test files run side by side, each with its own.
			"--bypass-lock",
		],
		{ cwd: webRoot, detached: true, stdio: ["ignore", "pipe", "pipe"], windowsHide: true },
	);
	live.add(child);
	const output = capture(child);
	try {
		await waitForServer(origin, child, output);
	} catch (error) {
		await stopPreview(child);
		throw error;
	}
	const stop = () => stopPreview(child);
	return { origin, stop, [Symbol.asyncDispose]: stop };
}

/** Keeps the last few kilobytes of the server's output, for when it fails to start. */
function capture(child: ChildProcess): () => string {
	let seen = "";
	const add = (chunk: Buffer) => {
		seen = (seen + chunk.toString()).slice(-4000);
	};
	child.stdout?.on("data", add);
	child.stderr?.on("data", add);
	return () => seen;
}

/** Resolves once the server answers; rejects if it exits or doesn't answer in time. */
async function waitForServer(
	origin: string,
	child: ChildProcess,
	output: () => string,
): Promise<void> {
	const deadline = Date.now() + 30_000;
	for (;;) {
		if (child.exitCode !== null || child.signalCode !== null) {
			throw new Error(`vite preview exited before it was ready:\n${output()}`);
		}
		const answered = await fetch(origin).then(
			() => true,
			() => false,
		);
		if (answered) return;
		if (Date.now() > deadline) {
			throw new Error(`vite preview was not ready after 30 s:\n${output()}`);
		}
		await Bun.sleep(100);
	}
}

/**
 * Ends the server's whole process group and waits until no member is left,
 * escalating to SIGKILL. Idempotent.
 */
async function stopPreview(child: ChildProcess): Promise<void> {
	if (!live.delete(child) || child.pid === undefined) return;
	const pgid = child.pid;
	signalGroup(pgid, "SIGTERM");
	const deadline = Date.now() + 3_000;
	while (groupAlive(pgid) && Date.now() < deadline) await Bun.sleep(50);
	if (groupAlive(pgid)) signalGroup(pgid, "SIGKILL");
}

/** Synchronous, so it can run from `exit` and signal handlers. */
function killAllPreviews(): void {
	for (const child of live) {
		if (child.pid !== undefined) signalGroup(child.pid, "SIGKILL");
	}
	live.clear();
}

function guard(): void {
	if (guarded) return;
	guarded = true;
	process.on("exit", killAllPreviews);
	for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"] as const) {
		process.once(signal, () => {
			killAllPreviews();
			process.exit(128 + constants.signals[signal]);
		});
	}
}

/**
 * Windows has no process groups, so the server's tree is ended with taskkill.
 * TODO(windows): check on a real machine that vite's node child ends with `bun`.
 */
function signalGroup(pgid: number, signal: NodeJS.Signals): void {
	if (process.platform === "win32") {
		try {
			execFileSync("taskkill", ["/pid", String(pgid), "/T", "/F"], {
				stdio: "ignore",
				windowsHide: true,
			});
		} catch {
			// taskkill fails when the process has already gone.
		}
		return;
	}
	try {
		process.kill(-pgid, signal);
	} catch (error) {
		if ((error as NodeJS.ErrnoException).code !== "ESRCH") throw error;
	}
}

function groupAlive(pgid: number): boolean {
	try {
		// Windows has no groups: the leader stands for the tree.
		process.kill(process.platform === "win32" ? pgid : -pgid, 0);
		return true;
	} catch {
		return false;
	}
}

async function freePort(): Promise<number> {
	const probe = Bun.serve({ port: 0, fetch: () => new Response("") });
	const port = probe.port;
	await probe.stop(true);
	if (port === undefined) throw new Error("the probe server has no port");
	return port;
}

/**
 * Opens the editor in a headless browser and waits until its graph has
 * rendered.
 *
 * The Chrome backend is needed: the editor observes `device-pixel-content-box`,
 * which WebKit (Bun's default backend) doesn't support. `BUN_CHROME_PATH`
 * overrides the browser; otherwise the pinned build, through the launcher from `ensureChromiumLauncher`, is used.
 *
 * Opening a second page in the same process fails, and so does leaving the
 * editor once it has been changed (its unsaved-changes prompt can't be
 * answered headlessly). A test therefore leaves the graph as it found it, by
 * undoing its edits, and the file shares one page.
 */
export async function openEditor(
	origin: string,
	preferences: Record<string, unknown> = {},
	/** The editor's address after the origin: `?test-handles` gives the page `window.wgn`. */
	path = "/editor",
): Promise<Bun.WebView> {
	const view = new Bun.WebView({
		width: 1400,
		height: 900,
		backend: await chromeBackend(),
		console: (type, ...args) => {
			if (type === "error") consoleErrors.push(args.map(String).join(" "));
		},
	});
	await absorbFirstReload(view, origin);
	// Preferences are read when the editor loads, so they're set on the origin first.
	await view.evaluate(
		`localStorage.setItem("webgpu-nodes:preferences", ${JSON.stringify(JSON.stringify(preferences))})`,
	);
	await view.navigate(`${origin}${path}`);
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
export async function chromeBackend(): Promise<"chrome" | { type: "chrome"; path: string }> {
	if (process.env.BUN_CHROME_PATH) return "chrome";
	const path = await ensureChromiumLauncher();
	return path ? { type: "chrome", path } : "chrome";
}

/**
 * A freshly launched browser reloads the first http page it loads, about 1.5 s
 * in, even a static one, which would wipe the editor's state and the hooks
 * the tests install. A throwaway page takes that reload.
 *
 * It also makes a headed browser's view behave as a headless one (on Linux the
 * browser is headed, see `chromium.ts`): the page gets the size the view was
 * made with, not that less the toolbar, and acts focused, though only one of
 * several windows can have focus.
 */
export async function absorbFirstReload(view: Bun.WebView, origin: string): Promise<void> {
	let loads = 0;
	const reloaded = new Promise<void>((resolve) => {
		view.onNavigated = () => {
			loads++;
			if (loads === 2) resolve();
		};
	});
	await view.navigate(`${origin}/`);
	// A file the page saves would otherwise land in the Downloads folder of whoever runs the tests.
	await view.cdp("Browser.setDownloadBehavior", { behavior: "deny" });
	await view.cdp("Emulation.setFocusEmulationEnabled", { enabled: true });
	await fitViewport(view);
	// Bounded in case a browser build doesn't reload.
	await Promise.race([reloaded, Bun.sleep(5000)]);
	view.onNavigated = null;
}

/** Grows a headed browser's window by its toolbar, so the page is as large as the window was. */
async function fitViewport(view: Bun.WebView): Promise<void> {
	const [inner, outer] = await evaluateJson<[[number, number], [number, number]]>(
		view,
		"JSON.stringify([[innerWidth, innerHeight], [outerWidth, outerHeight]])",
	);
	if (inner[0] === outer[0] && inner[1] === outer[1]) return;
	const { windowId } = await view.cdp<{ windowId: number }>("Browser.getWindowForTarget");
	await view.cdp("Browser.setWindowBounds", {
		windowId,
		bounds: { width: 2 * outer[0] - inner[0], height: 2 * outer[1] - inner[1] },
	});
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
 * timeout only bounds a failure. A condition set by a promise or a callback
 * that makes no DOM change needs `waitForJson` with a promise instead.
 * A timeout reports the value `found` has then, which says more than the
 * condition's own `false`.
 */
export async function waitFor(
	view: Bun.WebView,
	condition: string,
	what: string,
	timeoutMs = 15_000,
	found = condition,
): Promise<void> {
	await waitForJson<true>(view, `(${condition}) ? true : false`, what, timeoutMs, found);
}

/**
 * Like `waitFor`, but resolves with the JSON of `expression`'s value, read in
 * the same page task as the check: an element found by it can't have been
 * removed by a re-render between the wait and the read.
 */
export async function waitForJson<T>(
	view: Bun.WebView,
	expression: string,
	what: string,
	timeoutMs = 15_000,
	found = expression,
): Promise<T> {
	const json: unknown = await view.evaluate(`new Promise((resolve) => {
		const probe = () => { try { return ${expression}; } catch { return false; } };
		const lastFound = () => { try { return String(JSON.stringify(${found})); } catch (error) { return String(error); } };
		const finish = (result) => {
			observer.disconnect();
			for (const type of EVENTS) document.removeEventListener(type, check, true);
			clearTimeout(timer);
			resolve(result);
		};
		const check = () => {
			const value = probe();
			if (value) finish(JSON.stringify(value));
		};
		const EVENTS = ["input", "change", "keydown", "pointerup"];
		const observer = new MutationObserver(check);
		observer.observe(document.documentElement, { subtree: true, childList: true, attributes: true, characterData: true });
		for (const type of EVENTS) document.addEventListener(type, check, true);
		const timer = setTimeout(() => finish({ last: lastFound() }), ${String(timeoutMs)});
		check();
	})`);
	if (typeof json !== "string") {
		const { last } = json as { last: string };
		throw new Error(`timed out waiting for ${what}; last found ${last}`);
	}
	return JSON.parse(json) as T;
}

/** Like `waitFor`, for what a canvas shows, which changes without the DOM: checked every frame. */
export async function waitForPicture(
	view: Bun.WebView,
	condition: string,
	what: string,
	timeoutMs = 15_000,
): Promise<void> {
	const seen: unknown = await view.evaluate(`new Promise((resolve) => {
		const end = performance.now() + ${String(timeoutMs)};
		const check = () => {
			let holds = false;
			try { holds = !!(${condition}); } catch { /* No canvas yet. */ }
			if (holds || performance.now() > end) resolve(holds);
			else requestAnimationFrame(check);
		};
		check();
	})`);
	if (seen !== true) throw new Error(`timed out waiting for ${what}`);
}

/**
 * Starts recording, in the page, what the editor draws: the nodes and links
 * after every frame and every DOM change. `takeLinkGaps` reads it. The
 * recording sees a frame in which nodes are drawn and the links aren't, as
 * long as links were drawn before it.
 */
export async function watchLinks(view: Bun.WebView, node: string, edge: string): Promise<void> {
	await view.evaluate(`(() => {
		window.__linkWatch?.stop();
		const watch = { gaps: [], seen: false, stopped: false, stop() { this.stopped = true; observer.disconnect(); } };
		const look = (kind) => {
			const nodes = document.querySelectorAll(${JSON.stringify(node)}).length;
			const links = document.querySelectorAll(${JSON.stringify(edge)}).length;
			if (links > 0) watch.seen = true;
			else if (watch.seen && nodes > 0) watch.gaps.push(kind + ": " + nodes + " nodes, no links, at " + Math.round(performance.now()));
		};
		const frame = () => {
			if (watch.stopped) return;
			look("frame");
			requestAnimationFrame(frame);
		};
		const observer = new MutationObserver(() => look("change"));
		observer.observe(document.body, { subtree: true, childList: true });
		requestAnimationFrame(frame);
		window.__linkWatch = watch;
	})()`);
}

/** The frames and changes `watchLinks` saw with nodes drawn and no links, and forgets them. */
export async function takeLinkGaps(view: Bun.WebView): Promise<string[]> {
	return evaluateJson<string[]>(view, `JSON.stringify(window.__linkWatch.gaps.splice(0))`);
}

/** Stops what `watchLinks` started. */
export async function stopWatchingLinks(view: Bun.WebView): Promise<void> {
	await view.evaluate(`window.__linkWatch?.stop()`);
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
 * Like `centerOf`, once the element has stopped moving (a popover sliding in, a node
 * still being laid out) and is the one a click there would reach, not one drawn over it.
 * The test then clicks where a person could. With `text`, the element is the first of
 * `selector` whose text starts with it; with `left`, the point is that far from its left
 * edge, not its centre.
 */
export async function settledCenterOf(
	view: Bun.WebView,
	selector: string,
	{ text, left }: { text?: string; left?: number } = {},
): Promise<{ x: number; y: number }> {
	const found: unknown = await view.evaluate(`new Promise((resolve) => {
		const end = performance.now() + 15_000;
		const wanted = ${JSON.stringify(text ?? null)};
		const left = ${JSON.stringify(left ?? null)};
		let reached = "nothing found";
		let last = "";
		let still = 0;
		const check = () => {
			const el = [...document.querySelectorAll(${JSON.stringify(selector)})].find(
				(e) => wanted === null || (e.textContent ?? "").trim().startsWith(wanted),
			);
			let at = null;
			if (el) {
				const r = el.getBoundingClientRect();
				const key = [r.left, r.top, r.width, r.height].join();
				still = key === last ? still + 1 : 0;
				last = key;
				const x = r.left + (left ?? r.width / 2);
				const y = r.top + r.height / 2;
				const hit = document.elementFromPoint(x, y);
				reached = "at " + [x, y].map(Math.round) + ": " + (hit?.cloneNode().outerHTML ?? "outside the page");
				if (still >= 3 && r.width > 0 && hit && el.contains(hit)) at = { x, y };
			} else {
				still = 0;
			}
			if (at || performance.now() > end) resolve(JSON.stringify({ at, reached }));
			else requestAnimationFrame(check);
		};
		check();
	})`);
	const { at, reached } = JSON.parse(String(found)) as {
		at: { x: number; y: number } | null;
		reached: string;
	};
	if (!at) throw new Error(`${selector} never stood still where a click reaches it (${reached})`);
	return at;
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

/** Whether the question about replacing the open project is shown. */
export const REPLACE_QUESTION_SHOWN = `[...document.querySelectorAll('[role="alertdialog"]')].some((e) => (e.textContent ?? "").includes("Replace the open project?"))`;

/**
 * File → Upload, which `choose` clicks, with the picker answering with the bundle
 * `base64`. Returns whether the editor asks before replacing the open project: the
 * question is drawn within two frames of the pick, or not at all.
 */
export async function pickBundle(
	view: Bun.WebView,
	base64: string,
	choose: () => Promise<void>,
): Promise<boolean> {
	await view.evaluate(`(() => {
		window.__picker = HTMLInputElement.prototype.click;
		window.__picked = new Promise((resolve) => {
			HTMLInputElement.prototype.click = function () {
				if (this.type !== "file") return window.__picker.call(this);
				const bytes = Uint8Array.fromBase64(${JSON.stringify(base64)});
				const transfer = new DataTransfer();
				transfer.items.add(new File([bytes], "project.zip", { type: "application/zip" }));
				this.files = transfer.files;
				this.dispatchEvent(new Event("change"));
				requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
			};
		});
	})()`);
	try {
		await choose();
		return await evaluateJson<boolean>(
			view,
			`window.__picked.then(() => JSON.stringify(${REPLACE_QUESTION_SHOWN}))`,
		);
	} finally {
		await view.evaluate(`HTMLInputElement.prototype.click = window.__picker`);
	}
}

/**
 * Opens the menu at the first of `selector` whose text starts with `text`, once
 * it has stopped moving, and checks that it shows `item`: one click, so a lost
 * click fails the test instead of being retried.
 */
export async function openMenuWith(
	view: Bun.WebView,
	selector: string,
	text: string,
	item: string,
) {
	const at = await settledCenterOf(view, selector, { text });
	await view.click(at.x, at.y);
	await waitFor(
		view,
		`[...document.querySelectorAll('[role="menuitem"]')].some((e) => (e.textContent ?? "").trim().startsWith(${JSON.stringify(item)}))`,
		`"${item}" in the menu`,
		5_000,
	);
	// SvelteFlow drops a click that comes in the same instant as the end of a press on a
	// node, when the press ends over something else, here the menu that opened.
	await settleFrames(view);
}

/**
 * Clicks the first element of `selector` whose text starts with `text`, once
 * it's drawn: menus mount after the click that opens them. The element is
 * read in the page task that finds it, since a re-render can remove it
 * straight after.
 */
export async function clickText(view: Bun.WebView, selector: string, text: string) {
	const rect = await waitForJson<{ left: number; top: number; width: number; height: number }>(
		view,
		`(() => {
			const el = [...document.querySelectorAll(${JSON.stringify(selector)})].find((e) =>
				(e.textContent ?? "").trim().startsWith(${JSON.stringify(text)}));
			return el?.getBoundingClientRect();
		})()`,
		`"${text}" in ${selector}`,
	);
	await view.click(rect.left + rect.width / 2, rect.top + rect.height / 2);
}
