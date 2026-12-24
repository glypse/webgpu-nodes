/**
 * A start of an exported element cancelled, or its device lost, while it's under way: the start leaves
 * nothing behind (every GPU device it made is freed once the element has left the page), raises no
 * error and no unhandled rejection, and a lost device is started again rather than reported.
 *
 * The page holds one element; `gpu` makes its WebGPU device misbehave (see `gpuScript`), and the
 * project file is served late, so a start can be cancelled while it loads.
 */
import { afterAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import { probeWebGpu, served, serveExportPage, until } from "./export-page";
import { absorbFirstReload, chromeBackend, evaluateJson } from "./harness";

setDefaultTimeout(60_000);

const { origin, stop } = await serveExportPage();
afterAll(async () => {
	served.projectDelayMs = 0;
	await stop();
});

const WEBGPU = await probeWebGpu(origin, "/?renderer=webgl2");

/** Opens the page with the element on `renderer`, and its WebGPU device made as `gpu` says. */
async function open(renderer: string, gpu?: string): Promise<Bun.WebView> {
	const view = new Bun.WebView({
		width: 800,
		height: 600,
		backend: await chromeBackend(),
	});
	await absorbFirstReload(view, origin);
	const query = new URLSearchParams({ renderer });
	if (gpu) query.set("gpu", gpu);
	await view.navigate(`${origin}/?${query.toString()}`);
	return view;
}

/** Whether the page has any error event, unhandled rejection or devices still alive, as JSON. */
async function leftBehind(view: Bun.WebView) {
	return evaluateJson<{ errors: string[]; unhandled: string[]; live: number; made: number }>(
		view,
		`JSON.stringify({
			errors: window.__errors ?? [],
			unhandled: window.__unhandled ?? [],
			live: (window.__devices ?? []).filter((d) => !(window.__destroyed ?? new Set()).has(d)).length,
			made: (window.__devices ?? []).length,
		})`,
	);
}

/** Removes the element, then waits until the page has nothing of it left. */
async function removeElement(view: Bun.WebView) {
	await view.evaluate(`document.querySelector("root-interface").remove()`);
	await Bun.sleep(300);
}

describe("a start cancelled while the project file loads", () => {
	test("removed before its file arrives, its device requested: the device is freed once made, nothing is raised", async () => {
		served.projectDelayMs = 800;
		const view = await open("webgpu", "hold");
		try {
			await until(view, `window.__release !== undefined`, "the page's hook");
			await removeElement(view);
			await view.evaluate(`window.__release()`);
			await Bun.sleep(1200);
			const state = await leftBehind(view);
			expect(state.live).toBe(0);
			expect(state.errors).toEqual([]);
			expect(state.unhandled).toEqual([]);
		} finally {
			served.projectDelayMs = 0;
			view.close();
		}
	});

	test("its renderer changed before the file arrives: the start made draws with the new one", async () => {
		served.projectDelayMs = 800;
		const view = await open("webgpu", "hold");
		try {
			await view.evaluate(`document.querySelector("root-interface").renderer = "webgl2"`);
			await until(
				view,
				`document.querySelector("root-interface").drawnWith === "webgl2"`,
				"the element to draw with WebGL 2",
			);
			const state = await leftBehind(view);
			expect(state.errors).toEqual([]);
			expect(state.unhandled).toEqual([]);
		} finally {
			served.projectDelayMs = 0;
			view.close();
		}
	});
});

describe.skipIf(!WEBGPU)(
	"a WebGPU start cancelled while its file loads, after its device is made",
	() => {
		test("removed before its file arrives: the device made is freed, nothing is raised", async () => {
			served.projectDelayMs = 800;
			const view = await open("webgpu", "record");
			try {
				await until(view, `(window.__devices ?? []).length > 0`, "the device to be made");
				await removeElement(view);
				await Bun.sleep(1200);
				const state = await leftBehind(view);
				expect(state.made).toBe(1);
				expect(state.live).toBe(0);
				expect(state.errors).toEqual([]);
				expect(state.unhandled).toEqual([]);
			} finally {
				served.projectDelayMs = 0;
				view.close();
			}
		});
	},
);

describe.skipIf(!WEBGPU)("a WebGPU start cancelled while its device is requested", () => {
	test("removed while the device is pending: the device made later is freed, nothing is raised", async () => {
		const view = await open("webgpu", "hold");
		try {
			await until(view, `window.__release !== undefined`, "the page's hook");
			await Bun.sleep(500);
			await removeElement(view);
			await view.evaluate(`window.__release()`);
			await Bun.sleep(1000);
			const state = await leftBehind(view);
			expect(state.errors).toEqual([]);
			expect(state.unhandled).toEqual([]);
			expect(state.live).toBe(0);
		} finally {
			view.close();
		}
	});

	test("its renderer changed while the device is pending: WebGL 2 draws, and the device is freed when the page's last element leaves", async () => {
		const view = await open("webgpu", "hold");
		try {
			await until(view, `window.__release !== undefined`, "the page's hook");
			await view.evaluate(`document.querySelector("root-interface").renderer = "webgl2"`);
			await until(
				view,
				`document.querySelector("root-interface").drawnWith === "webgl2"`,
				"the element to draw with WebGL 2",
			);
			await view.evaluate(`window.__release()`);
			await Bun.sleep(500);
			await removeElement(view);
			const state = await leftBehind(view);
			expect(state.errors).toEqual([]);
			expect(state.unhandled).toEqual([]);
			expect(state.live).toBe(0);
		} finally {
			view.close();
		}
	});

	test("a device lost as its start compiles is made again, and the element draws with it, with no error", async () => {
		const view = await open("webgpu", "start");
		try {
			await until(
				view,
				`document.querySelector("root-interface").drawnWith === "webgpu"`,
				"the element to draw with WebGPU on its second device",
			);
			const state = await leftBehind(view);
			expect(state.made).toBe(2);
			expect(state.errors).toEqual([]);
			expect(state.unhandled).toEqual([]);
			await removeElement(view);
			expect((await leftBehind(view)).live).toBe(0);
		} finally {
			view.close();
		}
	});
});

describe("an export of the page with nothing started", () => {
	test("a removed element leaves no error", async () => {
		const view = await open("webgl2");
		try {
			await until(
				view,
				`document.querySelector("root-interface").drawnWith === "webgl2"`,
				"the element to draw",
			);
			await removeElement(view);
			const state = await leftBehind(view);
			expect(state.errors).toEqual([]);
			expect(state.unhandled).toEqual([]);
		} finally {
			view.close();
		}
	});
});
