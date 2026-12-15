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

// Cross-origin isolation, for SharedArrayBuffer and the live audio path. `credentialless`
// lets cross-origin media and images load without credentials, so assets from other origins still work.
const isolation = {
	"Cross-Origin-Opener-Policy": "same-origin",
	"Cross-Origin-Embedder-Policy": "credentialless",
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

export default defineConfig(({ command }) => {
	// Workspace packages resolve to their sources in dev, and to dist in builds. A
	// `conditions` list replaces Vite's defaults rather than adding to them.
	const source = (defaults: readonly string[]) =>
		command === "serve" ? { conditions: ["webgpu-nodes-source", ...defaults] } : {};
	return {
		plugins: [isolationHeaders(), tailwindcss(), sveltekit(config)],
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
		// GitHub Pages (where the release deploys) sets no headers, so the built app isn't isolated there.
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
