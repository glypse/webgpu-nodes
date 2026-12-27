import adapter from "@sveltejs/adapter-static";
import { type Config } from "@sveltejs/kit/vite";

/** GitHub Pages serves the app under a sub-path, given by `BASE_PATH` at build time. */
const dev = process.argv.includes("dev");
const base = dev ? "" : (process.env.BASE_PATH ?? "");

/**
 * SvelteKit + Svelte configuration, passed to the `sveltekit` Vite plugin
 * (SvelteKit 3 no longer reads `svelte.config.*`). Shared with ESLint, which
 * needs the same compiler options.
 */
export const config: Config = {
	prebundleSvelteLibraries: true,
	compilerOptions: {
		// Force runes mode for the project, except for libraries. Can be removed in svelte 6.
		runes: ({ filename }) =>
			filename.split(/[/\\]/).includes("node_modules") ? undefined : true,
	},
	adapter: adapter(),
	// hooks.client.ts registers the worker itself: SvelteKit's own registration would race it, and can't wait for control before the app starts.
	serviceWorker: { register: false },
	paths: {
		base: base as "" | `/${string}`,
	},
	// Sent as a meta tag, GitHub Pages having no headers to set: `frame-ancestors`
	// and `sandbox` are ignored there. Styles stay inline for SvelteFlow's nodes.
	csp: {
		mode: "hash",
		directives: {
			"default-src": ["self"],
			"script-src": ["self", "wasm-unsafe-eval"],
			"style-src": ["self", "unsafe-inline"],
			"img-src": ["self", "blob:", "data:"],
			"media-src": ["self", "blob:"],
			"font-src": ["self", "data:"],
			"worker-src": ["self", "blob:"],
			// The agent bridge (`LiveBridge`) connects to the MCP server on loopback.
			"connect-src": ["self", "blob:", "ws://127.0.0.1:*", "ws://localhost:*"],
			"object-src": ["none"],
			"base-uri": ["none"],
			"form-action": ["none"],
		},
	},
};
