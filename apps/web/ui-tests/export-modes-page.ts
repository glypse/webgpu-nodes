/**
 * The export of the root-interface fixture in both modes, each served as a bare page with a
 * `<root-interface gain="0.5">`, for the export-modes UI test.
 *
 * - `npm/`: the element module bundled as a site's bundler would, with `$player/element` resolved
 *   to the built package (`dist/element.js`). The bundle's `new URL("../wasm/…", import.meta.url)`
 *   resolves, from `/npm/element.js`, to `/wasm/…`, which is served from `packages/player/wasm/`.
 * - `inline/`: the export written to a folder with the player's inline files beside it, served as
 *   static files, and the element module loaded directly.
 */
import { copyFile, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";

import { GraphModel, type GraphProject } from "$core";

import { FIXTURE, RECORD_PAGE } from "./export-page";

const ROOT = join(import.meta.dir, "../../..");
const PLAYER = join(ROOT, "packages/player");
const PLAYER_ELEMENT = join(PLAYER, "dist/element.js");
const PLAYER_WASM = join(PLAYER, "wasm");
const PLAYER_INLINE = join(PLAYER, "inline");

/** The part of `inline/manifest.json` this reads: the files a project needs, and the video ones. */
type InlineManifest = { files: string[]; video: string[] };

/** The served export: the URLs of its two pages, and the wasm paths its pages asked for. */
export type ExportModes = {
	origin: string;
	/** The npm export's page; `?renderer=` picks the renderer. */
	npm: string;
	/** The inline export's page; `?renderer=` picks the renderer. */
	inline: string;
	/** Every `/wasm/…` path the npm page requested, in order. */
	wasmRequests: string[];
	stop: () => Promise<void>;
};

/** The page: the recorder, the element at gain 0.5, the error listener, and the module to load. */
function page(renderer: string, module: string): Response {
	return new Response(
		`<!doctype html><meta charset="utf-8"><body style="margin:0">` +
			`<script>${RECORD_PAGE}</script>` +
			`<root-interface renderer="${renderer}" gain="0.5" style="display:inline-block;width:64px;height:64px"></root-interface>` +
			`<script>window.__errors = []; for (const el of document.querySelectorAll("root-interface")) el.addEventListener("error", (event) => window.__errors.push(event.detail.message));</script>` +
			`<script type="module" src="${module}"></script>`,
		{ headers: { "content-type": "text/html" } },
	);
}

function fileOf(
	exported: { files: { path: string; contents: string | Uint8Array }[] },
	path: string,
) {
	const file = exported.files.find((f) => f.path === path);
	if (!file) throw new Error(`the export has no ${path}`);
	return file.contents;
}

/** Serves `path` from `dir`, or a 404 when it's not a file there. */
async function staticFile(dir: string, path: string): Promise<Response> {
	const file = Bun.file(join(dir, path));
	if (!(await file.exists())) return new Response("not found", { status: 404 });
	return new Response(file);
}

/** Exports the fixture in both modes, serves them, and returns their pages. */
export async function serveExportModes(): Promise<ExportModes> {
	const project = JSON.parse(await Bun.file(FIXTURE).text()) as GraphProject;
	const model = new GraphModel(project);
	const npm = model.exportProject({
		tag: "root-interface",
		renderers: ["webgpu", "webgl2"],
		language: "typescript",
		mode: "npm",
		svelte: false,
	});
	const inline = model.exportProject({
		tag: "root-interface",
		renderers: ["webgpu", "webgl2"],
		language: "javascript",
		mode: "inline",
		svelte: false,
	});
	model.dispose();

	const element = npm.files.find((f) => typeof f.contents === "string");
	if (!element) throw new Error("the npm export has no element module");
	const npmDir = await mkdtemp(join(tmpdir(), "export-npm-"));
	const inlineDir = await mkdtemp(join(tmpdir(), "export-inline-"));
	try {
		// The npm bundle, built as a site's bundler would: `$player/element` is the built package.
		await writeFile(join(npmDir, element.path), element.contents);
		const bundle = await Bun.build({
			entrypoints: [join(npmDir, element.path)],
			target: "browser",
			format: "esm",
			plugins: [
				{
					name: "player-package",
					setup(build) {
						build.onResolve({ filter: /^\$player\/element$/ }, () => ({
							path: PLAYER_ELEMENT,
						}));
					},
				},
			],
		});
		const [output] = bundle.outputs;
		if (!bundle.success || !output) {
			throw new Error(
				`bundling the npm element failed: ${bundle.logs.map((log) => log.message).join("\n")}`,
			);
		}
		const script = await output.text();
		const npmProject = fileOf(npm, "project.bin");
		if (typeof npmProject === "string") throw new Error("project.bin is not binary");

		// The inline folder: the export's files, and the player's inline files the export needs.
		for (const file of inline.files) {
			const target = join(inlineDir, file.path);
			await mkdir(dirname(target), { recursive: true });
			await writeFile(target, file.contents);
		}
		const player = inline.player;
		if (!player) throw new Error("the inline export names no player");
		const manifest = JSON.parse(
			await Bun.file(join(PLAYER_INLINE, "manifest.json")).text(),
		) as InlineManifest;
		const wasm = `wasm/${player.wasm}`;
		const needed = [
			...manifest.files.filter((path) => path.startsWith("js/")),
			...(player.video ? manifest.video : []),
			wasm,
		];
		for (const path of needed) {
			const target = join(inlineDir, "player", path);
			await mkdir(dirname(target), { recursive: true });
			await copyFile(join(PLAYER_INLINE, path), target);
		}
		const wasmRequests: string[] = [];
		const server = Bun.serve({
			port: 0,
			async fetch(request) {
				const { pathname, searchParams } = new URL(request.url);
				const renderer = searchParams.get("renderer") ?? "auto";
				if (pathname === "/npm/") return page(renderer, "/npm/element.js");
				if (pathname === "/npm/element.js") {
					return new Response(script, { headers: { "content-type": "text/javascript" } });
				}
				if (pathname === "/npm/project.bin") {
					return new Response(new Uint8Array(npmProject), {
						headers: { "content-type": "application/octet-stream" },
					});
				}
				if (pathname.startsWith("/wasm/")) {
					wasmRequests.push(pathname);
					return staticFile(PLAYER_WASM, basename(pathname));
				}
				if (pathname === "/inline/") return page(renderer, "/inline/root-interface.js");
				if (pathname.startsWith("/inline/")) {
					const path = pathname.slice("/inline/".length);
					if (path.split("/").includes(".."))
						return new Response("not found", { status: 404 });
					return staticFile(inlineDir, path);
				}
				return new Response("not found", { status: 404 });
			},
		});
		return {
			origin: server.url.origin,
			npm: `${server.url.origin}/npm/`,
			inline: `${server.url.origin}/inline/`,
			wasmRequests,
			stop: async () => {
				await server.stop(true);
				await rm(npmDir, { recursive: true, force: true });
				await rm(inlineDir, { recursive: true, force: true });
			},
		};
	} catch (error) {
		await rm(npmDir, { recursive: true, force: true });
		await rm(inlineDir, { recursive: true, force: true });
		throw error;
	}
}
