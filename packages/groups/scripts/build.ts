/**
 * Builds the package: `dist/index.js` (the library) and `dist/cli.js` (`wgn`), each
 * with the core inlined, the core's WebAssembly binary in `wasm/` beside `dist/` (as
 * the player ships its binaries), and the bundled type declarations.
 */
import { copyFile, mkdir, rm } from "node:fs/promises";
import { join } from "node:path";

import type { BunPlugin } from "bun";

const pkg = join(import.meta.dir, "..");
const dist = join(pkg, "dist");

/**
 * The core finds its binary from its own source, `src/wasm/init.ts`, three
 * folders below the core's root. Bundled into `dist/`, the binary sits one folder
 * up, in the package's `wasm/`, so the path is rewritten to match.
 */
const CORE_WASM_FROM = '"../../wasm/core_wasm_bg.wasm"';
const CORE_WASM_TO = '"../wasm/core_wasm_bg.wasm"';

const relocateCoreWasm: BunPlugin = {
	name: "relocate-core-wasm",
	setup(build) {
		build.onLoad({ filter: /core[\\/]src[\\/]wasm[\\/]init\.ts$/ }, async ({ path }) => {
			const text = await Bun.file(path).text();
			if (!text.includes(CORE_WASM_FROM)) {
				throw new Error(`${path} no longer loads the core binary from ${CORE_WASM_FROM}.`);
			}
			return { contents: text.replace(CORE_WASM_FROM, CORE_WASM_TO), loader: "ts" };
		});
	},
};

await rm(dist, { recursive: true, force: true });
const built = await Bun.build({
	entrypoints: [join(pkg, "src/index.ts"), join(pkg, "src/cli.ts")],
	outdir: dist,
	target: "node",
	format: "esm",
	// Inline the core's source, not its built `dist/`, so the bundle never lags it.
	conditions: ["webgpu-nodes-source"],
	// Dependencies the consumer installs: the MCP client and the TypeScript stripper.
	external: ["@modelcontextprotocol/sdk", "@modelcontextprotocol/sdk/*", "amaro"],
	// Shared code (the core) goes in one chunk both entries import, so a script the
	// CLI runs and the package's own import see one core and one set of classes.
	splitting: true,
	plugins: [relocateCoreWasm],
	sourcemap: "none",
});
if (!built.success) {
	for (const log of built.logs) console.error(log);
	throw new Error("The package didn't bundle.");
}

const wasmDir = join(pkg, "wasm");
await rm(wasmDir, { recursive: true, force: true });
await mkdir(wasmDir, { recursive: true });
await copyFile(join(pkg, "../core/wasm/core_wasm_bg.wasm"), join(wasmDir, "core_wasm_bg.wasm"));

// Declarations: one file holding the library's public types, with the core's inlined.
const dts = Bun.spawn(
	[
		process.execPath,
		"x",
		"dts-bundle-generator",
		"--no-check",
		"--project",
		"tsconfig.declarations.json",
		"-o",
		join(dist, "index.d.ts"),
		"src/index.ts",
	],
	{ cwd: pkg, stdout: "inherit", stderr: "inherit" },
);
if ((await dts.exited) !== 0) throw new Error("dts-bundle-generator failed.");
console.log(
	`Built ${built.outputs.map((output) => output.path.split("/").pop()).join(", ")} and copied the core binary to wasm/`,
);
