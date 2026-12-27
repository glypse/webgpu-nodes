/**
 * Exported elements of different projects on one page: each element is a bundle of its own, with
 * its own project file, and the page shares one renderer between them. Each element must show its
 * own picture, as it does alone on the page.
 */
import { afterAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { GraphModel, type GraphProject } from "$core";

import { probeWebGpu, serveExportPage, srgb, until, untilPixel } from "./export-page";
import { absorbFirstReload, chromeBackend, evaluateJson } from "./harness";

setDefaultTimeout(120_000);

const ROOT = join(import.meta.dir, "../../..");
const PLAYER = join(ROOT, "packages/player/src");
const PLAYER_WASM = join(ROOT, "packages/core/player-wasm/player-core.wasm");

/** Two projects with different pictures, each exported for WebGL 2 alone: no WGSL in either. */
/** Projects exported for WebGL 2 alone, and one exported for both renderers, for the allocation count. */
/**
 * Records every texture the page allocates, as WebGPU or WebGL 2 is asked for it, before any of the
 * page's own scripts run: the element's canvas target is one of them.
 */
const ALLOCATIONS = `window.__allocations = [];
if (typeof GPUDevice !== "undefined") {
	const create = GPUDevice.prototype.createTexture;
	GPUDevice.prototype.createTexture = function (descriptor) {
		const size = descriptor.size;
		window.__allocations.push({ api: "webgpu", width: size.width ?? size[0], height: size.height ?? size[1] ?? 1, format: descriptor.format });
		return create.call(this, descriptor);
	};
}
const storage = WebGL2RenderingContext.prototype.texStorage2D;
WebGL2RenderingContext.prototype.texStorage2D = function (target, levels, format, width, height) {
	window.__allocations.push({ api: "webgl2", width, height, format });
	return storage.call(this, target, levels, format, width, height);
};`;

const PROJECTS = [
	{ key: "first", tag: "pages-first-element", fixture: "smoke-uv" },
	{ key: "second", tag: "pages-second-element", fixture: "feature-output-vec4f-alpha" },
	{ key: "counted", tag: "pages-counted-element", fixture: "smoke-uv" },
];

type Served = { files: Map<string, Uint8Array | string> };

/** Exports `fixture` as an element `tag` for WebGL 2, and bundles its module with the player's sources. */
async function exportElement(
	fixture: string,
	tag: string,
	dir: string,
	renderers: ("webgpu" | "webgl2")[] = ["webgl2"],
) {
	const project = JSON.parse(
		await Bun.file(join(ROOT, "fixtures/gpu", fixture, "project.json")).text(),
	) as GraphProject;
	const model = new GraphModel(project);
	const exported = await model.exportProject({
		tag,
		renderers,
		language: "typescript",
		mode: "npm",
		framework: null,
	});
	model.dispose();
	const files = new Map<string, Uint8Array | string>();
	for (const file of exported.files) {
		files.set(file.path, file.contents);
	}
	const element = exported.files.find((file) => typeof file.contents === "string");
	if (!element) throw new Error(`${fixture} has no element module`);
	const base = join(dir, tag);
	await Bun.write(join(base, "player-core-base.ts"), 'export default "/player-core.wasm";\n');
	await Bun.write(join(base, element.path), element.contents);
	const bundle = await Bun.build({
		entrypoints: [join(base, element.path)],
		target: "browser",
		format: "esm",
		plugins: [
			{
				name: "player-sources",
				setup(build) {
					build.onResolve({ filter: /^\$player\/element\/webgl2$/ }, () => ({
						path: join(PLAYER, "element-webgl2.ts"),
					}));
					build.onResolve({ filter: /^\$player\/element\/webgpu$/ }, () => ({
						path: join(PLAYER, "element-webgpu.ts"),
					}));
					build.onResolve({ filter: /^\$player\/element$/ }, () => ({
						path: join(PLAYER, "element.ts"),
					}));
					build.onResolve({ filter: /^\$player\/wasm\/base$/ }, () => ({
						path: join(base, "player-core-base.ts"),
					}));
				},
			},
		],
	});
	const [output] = bundle.outputs;
	if (!bundle.success || !output) {
		throw new Error(
			`bundling ${tag} failed: ${bundle.logs.map((log) => log.message).join("\n")}`,
		);
	}
	return { files, script: await output.text() };
}

const dir = await mkdtemp(join(tmpdir(), "pages-"));
const elements = new Map<string, Served & { script: string; tag: string }>();
for (const project of PROJECTS) {
	const renderers = project.key === "counted" ? ["webgpu", "webgl2"] : ["webgl2"];
	const { files, script } = await exportElement(
		project.fixture,
		project.tag,
		dir,
		renderers as ("webgpu" | "webgl2")[],
	);
	elements.set(project.key, { files, script, tag: project.tag });
}
const wasm = await Bun.file(PLAYER_WASM).bytes();

const server = Bun.serve({
	port: 0,
	fetch(request) {
		const url = new URL(request.url);
		if (url.pathname === "/player-core.wasm") {
			return new Response(wasm, { headers: { "content-type": "application/wasm" } });
		}
		const [, key, name] = url.pathname.split("/");
		const element = key ? elements.get(key) : undefined;
		if (element && name === "element.js") {
			return new Response(element.script, { headers: { "content-type": "text/javascript" } });
		}
		if (element && name === "project.bin") {
			const file = element.files.get("project.bin");
			if (file instanceof Uint8Array) {
				return new Response(new Uint8Array(file), {
					headers: { "content-type": "application/octet-stream" },
				});
			}
		}
		// `?which=first,second` puts those elements on the page, each at a size of its own.
		const which = (url.searchParams.get("which") ?? "").split(",").filter(Boolean);
		const scripts = which
			.map((k) => `<script type="module" src="/${k}/element.js"></script>`)
			.join("");
		const tags = which
			.map((k) => {
				const tag = elements.get(k)?.tag ?? "";
				// Each element has a size of its own: the second is wider than it is tall.
				const box = k === "second" ? "width:96px;height:48px" : "width:64px;height:64px";
				const renderer = url.searchParams.get("renderer") ?? "webgl2";
				return `<${tag} data-key="${k}" renderer="${renderer}" style="display:inline-block;${box}"></${tag}>`;
			})
			.join("");
		return new Response(
			`<!doctype html><meta charset="utf-8"><script>${ALLOCATIONS}</script><body style="margin:0">${scripts}${tags}</body>`,
			{ headers: { "content-type": "text/html" } },
		);
	},
});
const origin = server.url.origin;
afterAll(async () => {
	await server.stop(true);
	await rm(dir, { recursive: true, force: true });
});

/** Every element on the page: its key, and its canvas's pixels, read back through a 2D canvas. */
const PIXELS = `JSON.stringify([...document.querySelectorAll("[data-key]")].map((el) => {
	const canvas = el.shadowRoot.querySelector("canvas");
	const copy = document.createElement("canvas");
	copy.width = canvas.width;
	copy.height = canvas.height;
	const context = copy.getContext("2d", { willReadFrequently: true });
	context.drawImage(canvas, 0, 0);
	return {
		key: el.dataset.key,
		drawnWith: el.drawnWith ?? null,
		width: canvas.width,
		height: canvas.height,
		pixels: Array.from(context.getImageData(0, 0, canvas.width, canvas.height).data),
	};
}))`;

type Shown = {
	key: string;
	drawnWith: string | null;
	width: number;
	height: number;
	pixels: number[];
};

/** Opens a page holding the elements `which`, waits until each has drawn, and reads them back. */
async function shown(which: readonly string[]): Promise<Map<string, Shown>> {
	const view = new Bun.WebView({ width: 800, height: 600, backend: await chromeBackend() });
	try {
		await absorbFirstReload(view, origin);
		await view.navigate(`${origin}/?which=${which.join(",")}`);
		const deadline = Date.now() + 60_000;
		let result: Shown[] = [];
		while (Date.now() < deadline) {
			result = await evaluateJson<Shown[]>(view, PIXELS);
			if (
				result.length === which.length &&
				// The renderer is chosen before its first frame: until then the canvas is empty.
				result.every(
					(s) =>
						s.drawnWith === "webgl2" &&
						s.width > 0 &&
						s.pixels.some((value) => value !== 0),
				)
			) {
				break;
			}
			await Bun.sleep(100);
		}
		return new Map(result.map((s) => [s.key, s]));
	} finally {
		view.close();
	}
}

/** The mean of each colour channel of a picture. */
function meanOf(picture: Shown): number[] {
	const sums = [0, 0, 0, 0];
	for (let i = 0; i < picture.pixels.length; i++) {
		const channel = i % 4;
		sums[channel] = (sums[channel] ?? 0) + (picture.pixels[i] ?? 0);
	}
	const count = picture.pixels.length / 4;
	return sums.map((sum) => sum / count);
}

/** The picture of the element `key` on the page; a page without it is a failed run. */
function pictureOf(pictures: Map<string, Shown>, key: string): Shown {
	const picture = pictures.get(key);
	if (!picture) throw new Error(`the page shows no element ${key}`);
	return picture;
}

/** The largest step, per channel, between two pictures of the same size. */
function largestStep(a: Shown, b: Shown): number {
	expect(a.pixels.length).toBe(b.pixels.length);
	let max = 0;
	for (let i = 0; i < a.pixels.length; i++) {
		max = Math.max(max, Math.abs((a.pixels[i] ?? 0) - (b.pixels[i] ?? 0)));
	}
	return max;
}

describe("two exported elements of different projects on one page, on WebGL 2", () => {
	test("each shows its own picture, as it does alone on the page", async () => {
		const both = await shown(["first", "second"]);
		const first = await shown(["first"]);
		const second = await shown(["second"]);
		expect(
			largestStep(pictureOf(both, "first"), pictureOf(first, "first")),
		).toBeLessThanOrEqual(1);
		expect(
			largestStep(pictureOf(both, "second"), pictureOf(second, "second")),
		).toBeLessThanOrEqual(1);
		// The two projects draw different pictures (their mean colours differ), so a wrong one would show.
		const secondMean = meanOf(pictureOf(second, "second"));
		expect(
			Math.max(
				...meanOf(pictureOf(first, "first")).map((m, c) =>
					Math.abs(m - (secondMean[c] ?? 0)),
				),
			),
		).toBeGreaterThan(1);
	});

	test("each is drawn at its own size, in the same page", async () => {
		const both = await shown(["first", "second"]);
		const first = pictureOf(both, "first");
		const second = pictureOf(both, "second");
		expect([first.width, first.height]).toEqual([64, 64]);
		expect([second.width, second.height]).toEqual([96, 48]);
	});
});

// The root export, for the device loss: its page is served here, and WebGPU decides whether it runs.
const root = await serveExportPage();
afterAll(root.stop);
const WEBGPU = await probeWebGpu(root.origin, "/");

describe.skipIf(!WEBGPU)("a WebGPU device lost after the element has drawn", () => {
	test("the element draws again with a new device, the same picture, and no error", async () => {
		const rootOrigin = root.origin;
		{
			const view = new Bun.WebView({
				width: 800,
				height: 600,
				backend: await chromeBackend(),
			});
			try {
				await absorbFirstReload(view, rootOrigin);
				await view.navigate(`${rootOrigin}/?renderer=webgpu&gpu=record`);
				await until(
					view,
					`document.querySelector("root-interface").drawnWith === "webgpu"`,
					"the element to draw with WebGPU",
				);
				// The root's output is its tint (1, 0.5, 0.25) times its gain of one half.
				const expected = [srgb(0.5), srgb(0.25), srgb(0.125), 255];
				await untilPixel(view, expected, "before the loss");
				await view.evaluate(`window.__devices[0].destroy()`);
				await until(
					view,
					`window.__devices.length > 1 && document.querySelector("root-interface").drawnWith === "webgpu"`,
					"the element to draw with a new device",
				);
				await untilPixel(view, expected, "after the loss");
				expect(
					await evaluateJson<string[]>(view, `JSON.stringify(window.__errors ?? [])`),
				).toEqual([]);
			} finally {
				view.close();
			}
		}
	});
});

/**
 * A one-pass export draws its last pass straight into the canvas: the element makes no texture of
 * the canvas's size in a float format, as it makes one when it draws into a texture first.
 */
const WEBGPU_FLOAT = "rgba16float";
const WEBGL2_FLOAT = 0x881a;
describe("the canvas of a one-pass export, drawn directly", () => {
	for (const renderer of ["webgpu", "webgl2"] as const) {
		test(`${renderer} makes no float texture of the canvas's size`, async () => {
			const view = new Bun.WebView({
				width: 800,
				height: 600,
				backend: await chromeBackend(),
			});
			try {
				await absorbFirstReload(view, origin);
				await view.navigate(`${origin}/?which=counted&renderer=${renderer}`);
				const deadline = Date.now() + 60_000;
				let drawn = false;
				while (Date.now() < deadline && !drawn) {
					drawn = await evaluateJson<boolean>(
						view,
						`JSON.stringify(document.querySelector("[data-key]")?.drawnWith === ${JSON.stringify(renderer)})`,
					);
					if (!drawn) await Bun.sleep(50);
				}
				expect(drawn).toBe(true);
				const allocations = await evaluateJson<
					{ api: string; width: number; height: number; format: string | number }[]
				>(view, `JSON.stringify(window.__allocations)`);
				const canvasFloats = allocations.filter(
					(a) =>
						a.width === 64 &&
						a.height === 64 &&
						(a.format === WEBGPU_FLOAT || a.format === WEBGL2_FLOAT),
				);
				expect(canvasFloats.length).toBe(0);
			} finally {
				view.close();
			}
		});
	}
});
