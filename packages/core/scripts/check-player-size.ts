import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { brotliCompressSync, constants } from "node:zlib";

const core = join(import.meta.dir, "..");
const wasmDir = join(core, "player-wasm");

/**
 * The most a player may weigh, in brotli at maximum quality: its JS plus its largest WASM tier.
 * Sizes are reported for every file; the ceiling catches accidents, and speed isn't traded for bytes.
 */
const CEILING = 150_000;

/** Brotli size at maximum quality, the figure the ceiling is set in. */
function brotli(bytes: Uint8Array): number {
	return brotliCompressSync(bytes, {
		params: { [constants.BROTLI_PARAM_QUALITY]: constants.BROTLI_MAX_QUALITY },
	}).length;
}

const built = await Bun.build({
	entrypoints: [join(core, "../player/src/index.ts")],
	minify: true,
	external: ["mediabunny"],
	target: "browser",
	format: "esm",
});
if (!built.success) {
	for (const log of built.logs) console.error(log);
	process.exit(1);
}
const output = built.outputs[0];
if (!output) {
	console.error("the player bundle has no output");
	process.exit(1);
}
const js = new Uint8Array(await output.arrayBuffer());

const sizes: Record<string, { raw: number; brotli: number }> = {};
let largestTier = 0;
for (const file of readdirSync(wasmDir)
	.filter((name) => name.endsWith(".wasm"))
	.sort()) {
	const wasm = readFileSync(join(wasmDir, file));
	const size = brotli(wasm);
	sizes[file] = { raw: wasm.length, brotli: size };
	largestTier = Math.max(largestTier, size);
}
const playerJs = { raw: js.length, brotli: brotli(js) };
sizes["player JS"] = playerJs;
console.log(JSON.stringify(sizes, null, 2));

const total = largestTier + playerJs.brotli;
console.log(
	`player JS + largest WASM tier: ${String(total)} bytes brotli, ceiling ${String(CEILING)} bytes`,
);

if (total > CEILING) {
	console.error(
		`the player is ${String(total)} bytes brotli, over its ${String(CEILING)} byte ceiling`,
	);
	process.exit(1);
}
