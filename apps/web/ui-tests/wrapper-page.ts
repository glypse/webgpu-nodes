/**
 * A framework wrapper served as a page for the UI tests. The root-interface fixture is exported
 * with its framework's wrapper, in npm mode and TypeScript; the app entry the caller gives is
 * bundled with it, with `$player/element` resolved to the built player, and served with
 * `project.bin` and `player-core.wasm`. The page has a `#app` element for the app to mount into,
 * and records the element's `error` events as `window.__errors`, which `until` reads, and the
 * WebGL 2 contexts, as `export-page.ts` does.
 *
 * Bare imports of the app and the wrapper resolve from `packages/export-checks`, where the
 * frameworks are pinned, so the test runs the versions the wrapper is tested with.
 *
 * Usage, for React (the wrapper file is `RootInterface.tsx`):
 *
 *     const page = await serveWrapperPage({
 *         framework: "react",
 *         app: {
 *             file: "app.tsx",
 *             source: (wrapper) => `import { createRoot } from "react-dom/client";
 *     import RootInterface from "${wrapper}";
 *     createRoot(document.getElementById("app")!).render(<RootInterface gain={0.5} />);`,
 *         },
 *     });
 *     // ... open `${page.origin}/` with a Bun.WebView, then `await page.stop()`.
 */
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

import { type Framework, GraphModel, type GraphProject } from "$core";
import type { BunPlugin } from "bun";

import { refuseTracking } from "./export-element";
import { FIXTURE, RECORD_PAGE } from "./export-page";
import { evaluateJson } from "./harness";

const ROOT = join(import.meta.dir, "../../..");
const PLAYER = join(ROOT, "packages/player/src");
const PLAYER_WASM = join(ROOT, "packages/core/player-wasm/player-core.wasm");
const PINNED = join(ROOT, "packages/export-checks");

/** The app: the file it's bundled as (its extension picks the loader) and its source. */
type WrapperApp = {
	file: string;
	/** The source, given the wrapper's module specifier without extension, such as `./RootInterface`. */
	source: (wrapper: string) => string;
};

/** The element's canvas size and its CSS size, as the page has them now. */
export function canvasAndCss(
	view: Bun.WebView,
): Promise<{ canvas: [number, number]; css: [number, number] }> {
	return evaluateJson(
		view,
		`JSON.stringify((() => {
			const canvas = document.querySelector("root-interface").shadowRoot.querySelector("canvas");
			const { width, height } = canvas.getBoundingClientRect();
			return { canvas: [canvas.width, canvas.height], css: [width, height] };
		})())`,
	);
}

export type WrapperPageOptions = {
	framework: Framework;
	app: WrapperApp;
	/** Bun.build plugins for the app and the wrapper, such as a framework's compiler. */
	plugins?: BunPlugin[];
};

export type WrapperPage = {
	origin: string;
	/** The wrapper's file name in the export, such as `RootInterface.tsx`. */
	wrapper: string;
	stop: () => Promise<void>;
};

/** The page: the recorder, the `#app` root, the error listener, and the app's bundle. */
const PAGE =
	`<!doctype html><meta charset="utf-8"><body style="margin:0">` +
	`<script>${RECORD_PAGE}</script>` +
	`<script>window.__errors = []; document.addEventListener("error", (event) => window.__errors.push(event.detail?.message), true);</script>` +
	`<div id="app"></div>` +
	`<script type="module" src="/app.js"></script>`;

/**
 * Exports the fixture with `framework` in npm mode, bundles `app` with it, and serves the page.
 * The caller stops the server when done.
 */
export async function serveWrapperPage(options: WrapperPageOptions): Promise<WrapperPage> {
	const project = JSON.parse(await Bun.file(FIXTURE).text()) as GraphProject;
	const model = new GraphModel(project);
	const exported = await model.exportProject({
		tag: "root-interface",
		renderers: ["webgpu", "webgl2"],
		language: "typescript",
		mode: "npm",
		framework: options.framework,
	});
	refuseTracking(exported);
	model.dispose();

	const element = exported.files.find((file) => file.path === "root-interface.ts");
	const wrapper = exported.files.find(
		(file) => typeof file.contents === "string" && file.path !== element?.path,
	);
	const projectFile = exported.files.find((file) => file.path === "project.bin");
	if (!element || typeof element.contents !== "string") {
		throw new Error("the export has no element module");
	}
	if (!wrapper || typeof wrapper.contents !== "string") {
		throw new Error(`the ${options.framework} export writes no wrapper`);
	}
	if (!projectFile || typeof projectFile.contents === "string") {
		throw new Error("the export has no project.bin");
	}
	const data = new Uint8Array(projectFile.contents);
	const wasm = await Bun.file(PLAYER_WASM).bytes();

	// Bun reports importers by their real path, which differs from tmpdir() on macOS (/var -> /private/var).
	const dir = await realpath(await mkdtemp(join(tmpdir(), "wrapper-page-")));
	try {
		const write = async (path: string, contents: string | Uint8Array) => {
			await mkdir(dirname(join(dir, path)), { recursive: true });
			await writeFile(join(dir, path), contents);
		};
		await write(element.path, element.contents);
		await write(wrapper.path, wrapper.contents);
		const wrapperModule = `./${wrapper.path.replace(/\.[^.]+$/, "")}`;
		await write(options.app.file, options.app.source(wrapperModule));
		await write("player-core-base.ts", 'export default "/player-core.wasm";\n');

		const bundle = await Bun.build({
			entrypoints: [join(dir, options.app.file)],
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
				...(options.plugins ?? []),
				{
					// Bare imports from the bundled files resolve from the pinned frameworks' package.
					name: "pinned-packages",
					setup(build) {
						build.onResolve({ filter: /^[^./]/ }, (args) => {
							if (!args.importer.startsWith(dir)) return undefined;
							return { path: Bun.resolveSync(args.path, PINNED) };
						});
					},
				},
			],
		});
		const [output] = bundle.outputs;
		if (!bundle.success || !output) {
			throw new Error(
				`bundling the ${options.framework} app failed: ${bundle.logs.map((log) => log.message).join("\n")}`,
			);
		}
		const script = await output.text();
		const server = Bun.serve({
			port: 0,
			fetch(request) {
				const { pathname } = new URL(request.url);
				if (pathname === "/")
					return new Response(PAGE, { headers: { "content-type": "text/html" } });
				if (pathname === "/app.js") {
					return new Response(script, { headers: { "content-type": "text/javascript" } });
				}
				if (pathname === "/player-core.wasm") {
					return new Response(wasm, { headers: { "content-type": "application/wasm" } });
				}
				if (pathname === "/project.bin") {
					return new Response(data, {
						headers: { "content-type": "application/octet-stream" },
					});
				}
				return new Response("not found", { status: 404 });
			},
		});
		return {
			origin: server.url.origin,
			wrapper: wrapper.path,
			stop: async () => {
				await server.stop(true);
			},
		};
	} finally {
		await rm(dir, { recursive: true, force: true });
	}
}
