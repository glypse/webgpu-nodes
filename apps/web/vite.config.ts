import os from "node:os";
import path from "node:path";

import { sveltekit } from "@sveltejs/kit/vite";
import tailwindcss from "@tailwindcss/vite";
import { defineConfig } from "vite";

import { config } from "./kit.config.ts";

export default defineConfig({
	plugins: [tailwindcss(), sveltekit(config)],
	ssr: {
		// A workspace package: built from source like $editor and $theme, so its
		// exports never come from a stale dist build.
		noExternal: ["$core", "$player", "$runtime"],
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
});
