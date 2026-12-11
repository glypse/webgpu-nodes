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

const ROOT = join(import.meta.dir, "../../..");
const FIXTURE = join(ROOT, "fixtures/props/root-interface/project.json");
const PLAYER = join(ROOT, "packages/player/src");
const PLAYER_WASM = join(ROOT, "packages/core/player-wasm/player-core.wasm");

/** Records the WebGL 2 contexts the page makes, and their losses, before any element is made. */
const RECORD_PAGE = `window.__webgl2Canvases = []; window.__contextLosses = 0;
const getContext = HTMLCanvasElement.prototype.getContext;
HTMLCanvasElement.prototype.getContext = function (kind, ...rest) {
	if (kind === "webgl2" && !this.__recorded) {
		this.__recorded = true;
		window.__webgl2Canvases.push(this);
		this.addEventListener("webglcontextlost", () => window.__contextLosses++);
	}
	return getContext.call(this, kind, ...rest);
};`;

/** The served files: the export's project file, whether to serve it as a newer format, and the page. */
export const served = { newerFormat: false };

/**
 * Bundles the emitted element, with the player's sources resolved, and serves the page and the
 * export's files for the suites to open. The player core's URL is the page's `/player-core.wasm`.
 */
export async function serveExportPage(): Promise<{ origin: string; stop: () => Promise<void> }> {
	const project = JSON.parse(await Bun.file(FIXTURE).text()) as GraphProject;
	const model = new GraphModel(project);
	const exported = model.exportProject({
		tag: "root-interface",
		renderers: ["webgpu", "webgl2"],
		language: "typescript",
	});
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
		await writeFile(
			join(dir, "player-core-url.ts"),
			'export const PLAYER_CORE_WASM = { base: "/player-core.wasm" };\n',
		);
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
						build.onResolve({ filter: /^\.\/player-core-url$/ }, () => ({
							path: join(dir, "player-core-url.ts"),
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
			fetch(request) {
				const url = new URL(request.url);
				if (url.pathname === "/element.js") {
					return new Response(script, { headers: { "content-type": "text/javascript" } });
				}
				if (url.pathname === "/player-core.wasm") {
					return new Response(wasm, { headers: { "content-type": "application/wasm" } });
				}
				if (url.pathname === "/project.bin") {
					const data = new Uint8Array(files.get("project.bin") as Uint8Array);
					// A major version this player doesn't read: bytes 4 and 5 hold it, little-endian.
					if (served.newerFormat) data[4] = 2;
					return new Response(data, {
						headers: { "content-type": "application/octet-stream" },
					});
				}
				// The recording and error listeners are attached while the page parses, so nothing is missed.
				const renderer = url.searchParams.get("renderer") ?? "auto";
				const count = Math.max(1, Number(url.searchParams.get("count") ?? 1));
				const elements = Array.from({ length: count }, (_, i) => {
					const gain = count === 1 ? 0.5 : (i + 1) / (count + 1);
					return `<root-interface data-index="${String(i)}" renderer="${renderer}" gain="${gain.toFixed(4)}" style="display:inline-block;width:64px;height:64px"></root-interface>`;
				}).join("");
				return new Response(
					`<!doctype html><meta charset="utf-8"><body style="margin:0">` +
						`<script>${RECORD_PAGE}</script>` +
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
