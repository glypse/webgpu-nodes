/**
 * What the editor does when the GPU device is lost, in a real browser. The loss is injected: a
 * page script, installed before the app's, replaces `device.lost` with a promise the test settles,
 * holds `queue.onSubmittedWorkDone` while a frame should stay unfinished, and counts what the
 * device is asked to do. Nothing here hangs the GPU.
 */
import { afterAll, afterEach, describe, expect, setDefaultTimeout, test } from "bun:test";

import {
	absorbFirstReload,
	chromeBackend,
	countNodes,
	evaluateJson,
	startPreview,
	waitFor,
	waitForPicture,
} from "./harness";

setDefaultTimeout(60_000);

const preview = await startPreview();
const views: Bun.WebView[] = [];
// Each page draws until it's closed: left open, they'd take the GPU from the tests after them.
afterEach(() => {
	for (const view of views.splice(0)) view.close();
});
afterAll(() => preview.stop());

const LOSS_KEY = "webgpu-nodes:gpu-loss";
/** A node the demo project computes with. */
const SIN = ".svelte-flow__node-sin";

const HOOKS = `(() => {
	window.__devices = [];
	window.__held = [];
	window.__hold = false;
	window.__noAdapter = false;
	window.__adapterRequests = 0;
	window.__modules = 0;
	window.__submits = 0;
	window.__lastSubmit = 0;
	const requestDevice = GPUAdapter.prototype.requestDevice;
	GPUAdapter.prototype.requestDevice = async function (...args) {
		const device = await requestDevice.apply(this, args);
		let lose = () => {};
		const lost = new Promise((resolve) => {
			lose = () => resolve({ reason: "unknown", message: "injected loss" });
		});
		Object.defineProperty(device, "lost", { value: lost });
		const done = device.queue.onSubmittedWorkDone.bind(device.queue);
		device.queue.onSubmittedWorkDone = () =>
			window.__hold ? new Promise((resolve) => window.__held.push(resolve)) : done();
		const sent = { lose, submits: 0, modules: 0 };
		const submit = device.queue.submit.bind(device.queue);
		device.queue.submit = (buffers) => {
			sent.submits++;
			window.__drawing = sent;
			window.__submits++;
			window.__lastSubmit = performance.now();
			submit(buffers);
		};
		const module = device.createShaderModule.bind(device);
		device.createShaderModule = (descriptor) => {
			sent.modules++;
			window.__modules++;
			return module(descriptor);
		};
		window.__devices.push(sent);
		return device;
	};
	const requestAdapter = GPU.prototype.requestAdapter;
	GPU.prototype.requestAdapter = function (...args) {
		window.__adapterRequests++;
		return window.__noAdapter ? Promise.resolve(null) : requestAdapter.apply(this, args);
	};
})()`;

/** The editor on WebGPU with the hooks installed, drawing. `keepStorage` keeps what an earlier page stored. */
async function openEditor(view?: Bun.WebView): Promise<Bun.WebView> {
	const opened =
		view ?? new Bun.WebView({ width: 1400, height: 900, backend: await chromeBackend() });
	if (!view) {
		views.push(opened);
		await absorbFirstReload(opened, preview.origin);
		await opened.cdp("Page.enable");
		await opened.cdp("Page.addScriptToEvaluateOnNewDocument", { source: HOOKS });
		await opened.evaluate(
			`localStorage.setItem("webgpu-nodes:preferences", ${JSON.stringify(JSON.stringify({ renderer: "webgpu" }))})`,
		);
	}
	await opened.navigate(`${preview.origin}/editor`);
	return opened;
}

const num = (view: Bun.WebView, name: string) =>
	evaluateJson<number>(view, `JSON.stringify(window.${name})`);

/** The editor, with a frame drawn on its first device. */
async function drawing(): Promise<Bun.WebView> {
	const view = await openEditor();
	await view.evaluate(`localStorage.removeItem(${JSON.stringify(LOSS_KEY)})`);
	// Past the renderer's own timing of the GPU, which submits 10 empty encoders one after another.
	await waitFor(
		view,
		`window.__submits > 30`,
		"frames to draw",
		undefined,
		`JSON.stringify({ submits: window.__submits, devices: window.__devices.length, adapters: window.__adapterRequests, notice: document.body.textContent.slice(-200) })`,
	);
	return view;
}

/** Loses the device that draws, while a frame is unfinished. */
async function loseDuringFrame(view: Bun.WebView) {
	await view.evaluate(`(() => { window.__holdAt = window.__submits; window.__hold = true; })()`);
	// A frame submitted once the hold is on stays unfinished. The check isn't a DOM change, so
	// it isn't waited for with `waitFor`.
	await waitForPicture(
		view,
		`window.__held.length > 0 && window.__submits > window.__holdAt`,
		"a frame held unfinished",
	);
	// A lost device settles the work it held, as a real one does.
	await view.evaluate(
		`(() => { window.__drawing.lose(); window.__hold = false; for (const release of window.__held.splice(0)) release(); })()`,
	);
}

/** Pauses the preview and waits until nothing has been submitted for well over the 50 ms a finished frame counts for. */
async function quiet(view: Bun.WebView) {
	await view.press(" ");
	await waitForPicture(
		view,
		`performance.now() - window.__lastSubmit > 500`,
		"the preview to go quiet",
	);
}

/** Resolves once the page has gone idle and drawn a frame, so what was queued before has run. */
async function idle(view: Bun.WebView) {
	await view.evaluate(
		`new Promise((resolve) => requestIdleCallback(() => requestAnimationFrame(() => resolve(true)), { timeout: 2000 }))`,
	);
}

/** The shader modules a backend makes for itself when it's created. */
const BACKEND_MODULES = 4;

/**
 * Waits until the editor has drawn its graph and the page has gone idle, then says what the
 * devices from the `from`th on were asked to do: a stopped preview sends them no work, and
 * makes no shader of the program.
 */
async function sentFrom(
	view: Bun.WebView,
	from: number,
): Promise<{ submits: number; programModules: number }> {
	await waitFor(view, `document.querySelectorAll(".svelte-flow__node").length > 0`, "the graph");
	await idle(view);
	return evaluateJson<{ submits: number; programModules: number }>(
		view,
		`JSON.stringify((() => {
			const devices = window.__devices.slice(${String(from)});
			return {
				submits: devices.reduce((sum, d) => sum + d.submits, 0),
				programModules: devices.reduce((sum, d) => sum + Math.max(0, d.modules - ${String(BACKEND_MODULES)}), 0),
			};
		})())`,
	);
}

const STOPPED = `document.body.textContent.includes("Drawing stopped")`;
const RUN_AGAIN = `[...document.querySelectorAll("button")].find((b) => b.textContent.trim() === "Run again")`;

describe("a lost device", () => {
	test("isn't made twice when a renderer is chosen in the preferences", async () => {
		const view = await drawing();
		expect(await num(view, "__adapterRequests")).toBe(1);
	});

	test("with a frame unfinished stops the program, makes a device again, and Run again draws", async () => {
		const view = await drawing();
		const devices = await num(view, "__devices.length");
		await loseDuringFrame(view);
		await waitFor(view, STOPPED, "the notice");
		await waitFor(view, `window.__devices.length > ${String(devices)}`, "a new device");
		expect(await sentFrom(view, devices)).toEqual({ submits: 0, programModules: 0 });
		const submits = await num(view, "__submits");
		expect(await evaluateJson<boolean>(view, `JSON.stringify(!!${RUN_AGAIN})`)).toBe(true);

		await view.evaluate(`${RUN_AGAIN}.click()`);
		await waitFor(view, `window.__submits > ${String(submits + 2)}`, "frames drawn again");
		await waitFor(view, `!(${STOPPED})`, "the notice gone");
		expect(
			await evaluateJson<string | null>(
				view,
				`JSON.stringify(localStorage.getItem(${JSON.stringify(LOSS_KEY)}))`,
			),
		).toBeNull();
	});

	test("with nothing unfinished recovers by itself, and a paused preview draws a frame", async () => {
		const view = await drawing();
		await quiet(view);
		const submits = await num(view, "__submits");
		const devices = await num(view, "__devices.length");
		await view.evaluate(`window.__drawing.lose()`);
		await waitForPicture(view, `window.__devices.length > ${String(devices)}`, "a new device");
		await waitForPicture(view, `window.__submits > ${String(submits)}`, "a frame drawn again");
		expect(await evaluateJson<boolean>(view, `JSON.stringify(${STOPPED})`)).toBe(false);
	});

	test("a changed graph doesn't run the program until Run again", async () => {
		const view = await drawing();
		const devices = await num(view, "__devices.length");
		await loseDuringFrame(view);
		await waitFor(view, STOPPED, "the notice");
		await waitFor(view, `window.__devices.length > ${String(devices)}`, "a new device");
		expect(await sentFrom(view, devices)).toEqual({ submits: 0, programModules: 0 });
		const modules = await num(view, "__modules");
		const submits = await num(view, "__submits");
		const sines = await countNodes(view, SIN);
		await view.click(SIN);
		await view.press("Delete");
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(SIN)}).length === ${String(sines - 1)}`,
			"the node deleted",
		);
		expect(await sentFrom(view, devices)).toEqual({ submits: 0, programModules: 0 });
		expect(await num(view, "__modules")).toBe(modules);
		expect(await num(view, "__submits")).toBe(submits);
		expect(await evaluateJson<boolean>(view, `JSON.stringify(${STOPPED})`)).toBe(true);
		await view.evaluate(`${RUN_AGAIN}.click()`);
		await waitFor(view, `window.__submits > ${String(submits + 2)}`, "the changed graph drawn");
		expect(await num(view, "__modules")).toBeGreaterThan(modules);
	});

	test("is remembered by a reload, which shows the notice instead of drawing", async () => {
		const view = await drawing();
		await loseDuringFrame(view);
		await waitFor(view, STOPPED, "the notice");
		await openEditor(view);
		await waitFor(view, STOPPED, "the notice after the reload");
		expect(await sentFrom(view, 0)).toEqual({ submits: 0, programModules: 0 });
		await view.evaluate(`${RUN_AGAIN}.click()`);
		await waitFor(view, `window.__submits > 2`, "frames drawn after Run again");
	});

	test("with an edit just made is recorded for the program that was drawn: a reload, which brings back the saved project, shows the notice", async () => {
		const view = await drawing();
		const sines = await countNodes(view, SIN);
		await view.click(SIN);
		await view.press("Delete");
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(SIN)}).length === ${String(sines - 1)}`,
			"the node deleted",
		);
		await loseDuringFrame(view);
		await waitFor(view, STOPPED, "the notice");
		// The edit is unsaved, so the page asks before it leaves; the reload is the point here.
		const reload = { done: false };
		const reloading = openEditor(view).finally(() => {
			reload.done = true;
		});
		while (!reload.done) {
			// The command fails until the dialog is open, and the page can't answer anything else meanwhile.
			const accepted = await view.cdp("Page.handleJavaScriptDialog", { accept: true }).then(
				() => true,
				() => false,
			);
			if (accepted) break;
		}
		await reloading;
		await waitFor(view, STOPPED, "the notice after the reload");
	});

	test("is forgotten by a reload after 5 minutes", async () => {
		const view = await drawing();
		await loseDuringFrame(view);
		await waitFor(view, STOPPED, "the notice");
		await view.evaluate(
			`localStorage.setItem(${JSON.stringify(LOSS_KEY)}, JSON.stringify({ ...JSON.parse(localStorage.getItem(${JSON.stringify(LOSS_KEY)})), at: Date.now() - 301000 }))`,
		);
		await openEditor(view);
		await waitFor(view, `window.__submits > 2`, "frames to draw");
		expect(await evaluateJson<boolean>(view, `JSON.stringify(${STOPPED})`)).toBe(false);
	});

	const GPU_OFF = `document.body.textContent.includes("The browser gives no GPU any more")`;

	for (const unfinished of [false, true]) {
		test(`followed by no adapter says the browser gives no GPU, with ${unfinished ? "a frame unfinished" : "nothing unfinished"}`, async () => {
			const view = await drawing();
			await view.evaluate(`window.__noAdapter = true`);
			if (unfinished) await loseDuringFrame(view);
			else {
				await quiet(view);
				await view.evaluate(`window.__drawing.lose()`);
			}
			await waitForPicture(view, GPU_OFF, "the notice", 20_000);
			// It stays: nothing replaces it once the retries have failed.
			await idle(view);
			expect(await evaluateJson<boolean>(view, `JSON.stringify(${GPU_OFF})`)).toBe(true);
			expect(
				await evaluateJson<boolean>(
					view,
					`JSON.stringify(document.body.textContent.includes("Save the project"))`,
				),
			).toBe(true);
		});
	}
});
