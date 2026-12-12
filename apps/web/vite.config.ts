import os from "node:os";
import path from "node:path";

import { sveltekit } from "@sveltejs/kit/vite";
import tailwindcss from "@tailwindcss/vite";
import { defaultClientConditions, defaultServerConditions, defineConfig } from "vite";

import { config } from "./kit.config.ts";

export default defineConfig(({ command }) => {
	// Workspace packages resolve to their sources in dev, and to dist in builds. A
	// `conditions` list replaces Vite's defaults rather than adding to them.
	const source = (defaults: readonly string[]) =>
		command === "serve" ? { conditions: ["webgpu-nodes-source", ...defaults] } : {};
	return {
		plugins: [tailwindcss(), sveltekit(config)],
		resolve: source(defaultClientConditions),
		ssr: {
			// A workspace package: built from source like $editor and $theme, so its
			// exports never come from a stale dist build.
			noExternal: ["$core", "$player", "$runtime"],
			resolve: source(defaultServerConditions),
		},
		// The core's WASM initialises with top-level await, which IIFE workers can't hold.
		worker: { format: "es" },
		server: {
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
