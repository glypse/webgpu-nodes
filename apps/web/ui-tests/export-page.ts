/**
 * The export of the root-interface fixture, served as a bare page for the UI tests: the element
 * module bundled with the player's sources, `player-core.wasm`, and `project.bin`. The page holds
 * `?count=N` elements (one with `gain` 0.5, or N with distinct gains), and records every WebGL 2
 * context made and lost, as `window.__webgl2Canvases` and `window.__contextLosses`.
 */
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { GraphModel, type GraphProject } from "$core";

import { refuseTracking } from "./export-element";
import { absorbFirstReload, chromeBackend, evaluateJson } from "./harness";

const ROOT = join(import.meta.dir, "../../..");
export const FIXTURE = join(ROOT, "fixtures/props/root-interface/project.json");
const PLAYER = join(ROOT, "packages/player/src");
const PLAYER_WASM = join(ROOT, "packages/core/player-wasm/player-core.wasm");

/** Records the WebGL 2 contexts the page makes, and their losses, before any element is made. */
export const RECORD_PAGE = `window.__webgl2Canvases = []; window.__contextLosses = 0;
const getContext = HTMLCanvasElement.prototype.getContext;
HTMLCanvasElement.prototype.getContext = function (kind, ...rest) {
	if (kind === "webgl2" && !this.__recorded) {
		this.__recorded = true;
		window.__webgl2Canvases.push(this);
		this.addEventListener("webglcontextlost", () => window.__contextLosses++);
	}
	return getContext.call(this, kind, ...rest);
};`;

/**
 * The file as a newer format major version the player refuses: the version is in the container
 * behind the `WGNZ` magic, so the file is served inflated, with the version bumped.
 */
export async function newerFormat(file: Uint8Array<ArrayBuffer>): Promise<Uint8Array<ArrayBuffer>> {
	const container = new Uint8Array(
		await new Response(
			new Blob([file.subarray(4)])
				.stream()
				.pipeThrough(new DecompressionStream("deflate-raw")),
		).arrayBuffer(),
	);
	// Bytes 4 and 5 of the container hold its major version, little-endian.
	container[4] = 0xff;
	return container;
}

/** The served files: the export's project file, whether to serve it as a newer format, and the page. */
export const served = { newerFormat: false, projectDelayMs: 0 };

/**
 * Makes the page's WebGPU device misbehave: `hold` keeps every device request waiting until
 * `window.__release()`, `start` destroys the first device as soon as it's made. Every device made is
 * kept in `window.__devices`, and the destroyed ones in `window.__destroyed`.
 */
function gpuScript(mode: string): string {
	return `window.__devices = []; window.__destroyed = new Set();
const held = new Promise((resolve) => { window.__release = resolve; });
const destroy = GPUDevice.prototype.destroy;
GPUDevice.prototype.destroy = function () { window.__destroyed.add(this); return destroy.call(this); };
const request = GPUAdapter.prototype.requestDevice;
GPUAdapter.prototype.requestDevice = async function (...args) {
	const first = window.__devices.length === 0;
	if (${JSON.stringify(mode)} === "hold") await held;
	const device = await request.apply(this, args);
	window.__devices.push(device);
	if (${JSON.stringify(mode)} === "start" && first) device.destroy();
	return device;
};`;
}

/**
 * Bundles the emitted element, with the player's sources resolved, and serves the page and the
 * export's files for the suites to open. The player core's URL is the page's `/player-core.wasm`.
 */
export async function serveExportPage(): Promise<{ origin: string; stop: () => Promise<void> }> {
	const project = JSON.parse(await Bun.file(FIXTURE).text()) as GraphProject;
	const model = new GraphModel(project);
	const exported = await model.exportProject({
		tag: "root-interface",
		renderers: ["webgpu", "webgl2"],
		language: "typescript",
		mode: "npm",
		framework: null,
	});
	refuseTracking(exported);
	model.dispose();
	const wasm = await Bun.file(PLAYER_WASM).bytes();
	const dir = await mkdtemp(join(tmpdir(), "element-page-"));
	try {
		const files = new Map<string, Uint8Array | string>();
		for (const file of exported.files) {
			await writeFile(join(dir, file.path), file.contents);
			if (typeof file.contents !== "string") files.set(file.path, file.contents);
		}
		const element = exported.files.find((file) => typeof file.contents === "string");
		if (!element) throw new Error("the export has no element module");
		await writeFile(join(dir, "player-core-base.ts"), 'export default "/player-core.wasm";\n');
		const bundle = await Bun.build({
			entrypoints: [join(dir, element.path)],
			target: "browser",
			format: "esm",
			plugins: [
				{
					name: "player-sources",
					setup(build) {
						build.onResolve({ filter: /^\$player\/element$/ }, () => ({
							path: join(PLAYER, "element.ts"),
						}));
						build.onResolve({ filter: /^\$player\/wasm\/base$/ }, () => ({
							path: join(dir, "player-core-base.ts"),
						}));
					},
				},
			],
		});
		const [output] = bundle.outputs;
		if (!bundle.success || !output) {
			throw new Error(
				`bundling the element failed: ${bundle.logs.map((log) => log.message).join("\n")}`,
			);
		}
		const script = await output.text();
		const server = Bun.serve({
			port: 0,
			async fetch(request) {
				const url = new URL(request.url);
				if (url.pathname === "/element.js") {
					return new Response(script, { headers: { "content-type": "text/javascript" } });
				}
				if (url.pathname === "/player-core.wasm") {
					return new Response(wasm, { headers: { "content-type": "application/wasm" } });
				}
				if (url.pathname === "/project.bin") {
					await Bun.sleep(served.projectDelayMs);
					const data = new Uint8Array(files.get("project.bin") as Uint8Array);
					return new Response(served.newerFormat ? await newerFormat(data) : data, {
						headers: { "content-type": "application/octet-stream" },
					});
				}
				// The recording and error listeners are attached while the page parses, so nothing is missed.
				const renderer = url.searchParams.get("renderer") ?? "auto";
				const count = Math.max(1, Number(url.searchParams.get("count") ?? 1));
				const gpu = url.searchParams.get("gpu");
				const elements = Array.from({ length: count }, (_, i) => {
					const gain = count === 1 ? 0.5 : (i + 1) / (count + 1);
					return `<root-interface data-index="${String(i)}" renderer="${renderer}" gain="${gain.toFixed(4)}" style="display:inline-block;width:64px;height:64px"></root-interface>`;
				}).join("");
				return new Response(
					`<!doctype html><meta charset="utf-8"><body style="margin:0">` +
						`<script>${RECORD_PAGE}</script>` +
						(gpu ? `<script>${gpuScript(gpu)}</script>` : "") +
						`<script>window.__unhandled = []; addEventListener("unhandledrejection", (event) => window.__unhandled.push(String(event.reason)));</script>` +
						elements +
						`<script>window.__errors = []; for (const el of document.querySelectorAll("root-interface")) el.addEventListener("error", (event) => window.__errors.push(event.detail.message));</script>` +
						`<script type="module" src="/element.js"></script>`,
					{ headers: { "content-type": "text/html" } },
				);
			},
		});
		return {
			origin: server.url.origin,
			stop: async () => {
				await server.stop(true);
			},
		};
	} finally {
		await rm(dir, { recursive: true, force: true });
	}
}

/** The pixel an sRGB value of linear `x` encodes to, as 8 bits. */
export function srgb(x: number): number {
	const e = x <= 0.0031308 ? 12.92 * x : 1.055 * x ** (1 / 2.4) - 0.055;
	return Math.round(Math.min(1, Math.max(0, e)) * 255);
}

/** A canvas's size and its RGBA bytes, row by row from the top. */
export type Pixels = { width: number; height: number; data: number[] };

/**
 * The element's canvas, copied into a 2D canvas; null until it's sized.
 *
 * Copied in an animation frame, after the element's draw (its loop asked for that frame
 * first): Chrome on Linux copies a WebGPU canvas blank once its frame has been presented.
 */
const READ_CANVAS = `new Promise((resolve) => requestAnimationFrame(() => {
	const canvas = document.querySelector("root-interface").shadowRoot.querySelector("canvas");
	if (!canvas.width) return resolve(JSON.stringify(null));
	const copy = document.createElement("canvas");
	copy.width = canvas.width;
	copy.height = canvas.height;
	const context = copy.getContext("2d", { willReadFrequently: true });
	context.drawImage(canvas, 0, 0);
	const { data } = context.getImageData(0, 0, canvas.width, canvas.height);
	resolve(JSON.stringify({ width: canvas.width, height: canvas.height, data: [...data] }));
}))`;

/** The canvas of the page's one `root-interface`, read back; null until it's sized. */
export async function readCanvas(view: Bun.WebView): Promise<Pixels | null> {
	return evaluateJson<Pixels | null>(view, READ_CANVAS);
}

/**
 * The centre pixel of the page's `root-interface` canvas as the screen shows it, from a screenshot.
 * A WebGPU canvas that wasn't drawn in the frame reads back blank, though the screen still shows
 * its last picture, so a still is checked here rather than with `readCanvas`.
 */
export async function screenCentre(
	view: Bun.WebView,
	tag = "root-interface",
): Promise<number[] | null> {
	const png = await view.screenshot({ encoding: "base64" });
	return evaluateJson<number[] | null>(
		view,
		`JSON.stringify(await (async () => {
			const canvas = document.querySelector(${JSON.stringify(tag)}).shadowRoot.querySelector("canvas");
			if (!canvas.width) return null;
			const rect = canvas.getBoundingClientRect();
			const bytes = Uint8Array.fromBase64(${JSON.stringify(png)});
			const bitmap = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
			const copy = document.createElement("canvas");
			copy.width = bitmap.width;
			copy.height = bitmap.height;
			const context = copy.getContext("2d", { willReadFrequently: true });
			context.drawImage(bitmap, 0, 0);
			const x = Math.floor(((rect.left + rect.width / 2) * bitmap.width) / innerWidth);
			const y = Math.floor(((rect.top + rect.height / 2) * bitmap.height) / innerHeight);
			return [...context.getImageData(x, y, 1, 1).data];
		})())`,
	);
}

/** The RGBA of a canvas's centre pixel. */
export function centreOf(pixels: Pixels): number[] {
	const i = ((pixels.height >> 1) * pixels.width + (pixels.width >> 1)) * 4;
	return pixels.data.slice(i, i + 4);
}

/** Polls until `condition` (a page expression) holds, or fails with the page's error events. */
export async function until(
	view: Bun.WebView,
	condition: string,
	what: string,
	timeoutMs = 15_000,
) {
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

/** Waits until the centre pixel's channels are `expected`, within 3 of 255. */
export async function untilPixel(view: Bun.WebView, expected: readonly number[], what: string) {
	const deadline = Date.now() + 15_000;
	let last: number[] | null = null;
	while (Date.now() < deadline) {
		last = await screenCentre(view);
		if (last && expected.every((v, i) => Math.abs((last?.[i] ?? -999) - v) <= 3)) return;
		await Bun.sleep(50);
	}
	throw new Error(
		`${what}: the centre pixel is ${JSON.stringify(last)}, expected ${expected.join(",")}`,
	);
}

/**
 * Whether this browser gives WebGPU an adapter, on the page at `origin` + `path`. The pinned
 * build does on Linux, not on macOS (see `chromium.ts`).
 */
export async function probeWebGpu(origin: string, path: string): Promise<boolean> {
	const view = new Bun.WebView({ width: 200, height: 200, backend: await chromeBackend() });
	try {
		await absorbFirstReload(view, origin);
		await view.navigate(`${origin}${path}`);
		return (
			(await view.evaluate(
				`(async () => { if (!navigator.gpu) return false; return (await navigator.gpu.requestAdapter()) !== null; })()`,
			)) === true
		);
	} finally {
		view.close();
	}
}
