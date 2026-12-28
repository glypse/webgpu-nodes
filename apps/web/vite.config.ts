import os from "node:os";
import path from "node:path";

import { sveltekit } from "@sveltejs/kit/vite";
import tailwindcss from "@tailwindcss/vite";
import {
	type Connect,
	defaultClientConditions,
	defaultServerConditions,
	defineConfig,
	type Plugin,
} from "vite";

import { config } from "./kit.config.ts";

// Cross-origin isolation, for SharedArrayBuffer and the live audio path. Matches the
// headers the service worker adds on GitHub Pages. WEBGPU_NODES_HEADERLESS=1 serves
// without them, to test that worker.
const isolation: Record<string, string> =
	process.env.WEBGPU_NODES_HEADERLESS === "1"
		? {}
		: {
				"Cross-Origin-Opener-Policy": "same-origin",
				"Cross-Origin-Embedder-Policy": "require-corp",
			};

/** Sets the isolation headers on every response, ahead of SvelteKit's own middleware, which answers pages without Vite's header setting. */
function isolationHeaders(): Plugin {
	const apply = (server: { middlewares: Connect.Server }) => {
		server.middlewares.use((_request, response, next) => {
			for (const [name, value] of Object.entries(isolation)) response.setHeader(name, value);
			next();
		});
	};
	return {
		name: "isolation-headers",
		configureServer: apply,
		configurePreviewServer: apply,
	};
}

/**
 * Names the files a worker loads as the page's are named, so both ask for the same one: SvelteKit
 * gives workers a folder of their own, and the browser downloaded the WebAssembly core twice.
 */
function sharedWorkerAssets(): Plugin {
	return {
		name: "shared-worker-assets",
		enforce: "post",
		config: () => ({
			worker: {
				rolldownOptions: {
					output: { assetFileNames: "_app/immutable/assets/[name].[hash][extname]" },
				},
			},
		}),
	};
}

export default defineConfig(({ command }) => {
	// Workspace packages resolve to their sources in dev, and to dist in builds. A
	// `conditions` list replaces Vite's defaults rather than adding to them.
	const source = (defaults: readonly string[]) =>
		command === "serve" ? { conditions: ["webgpu-nodes-source", ...defaults] } : {};
	return {
		plugins: [isolationHeaders(), tailwindcss(), sveltekit(config), sharedWorkerAssets()],
		resolve: source(defaultClientConditions),
		ssr: {
			// A workspace package: built from source like $editor and $theme, so its
			// exports never come from a stale dist build.
			noExternal: ["$core", "$player", "$runtime"],
			resolve: source(defaultServerConditions),
		},
		// The core's WASM initialises with top-level await, which IIFE workers can't hold.
		worker: { format: "es" },
		build: {
			rolldownOptions: {
				output: {
					// The code pane's libraries and modules share one named chunk, so a
					// request for it can be told apart from the editor's own chunks.
					codeSplitting: {
						groups: [
							{
								name: "code-pane",
								test: /[\\/](@codemirror|@lezer|codemirror)[\\/]|[\\/]lib[\\/]code[\\/](CodePane|group-text|theme)/,
							},
						],
					},
				},
			},
		},
		preview: { headers: isolation },
		server: {
			headers: isolation,
			fs: {
				allow: [
					path.join(os.homedir(), ".bun", "install", "cache"),
					// Workers load their module by URL, which no allowed import vouches for.
					path.resolve(import.meta.dirname, "../../packages"),
				],
			},
		},
	};
});
