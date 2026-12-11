import { readFileSync } from "node:fs";
import { join } from "node:path";
import { brotliCompressSync, constants } from "node:zlib";

const core = join(import.meta.dir, "..");
const budgetPath = join(core, "crates/player-core/size-budget.json");

/** A budget per tier of `player-core`, by the tier's name (`base` is `player-core.wasm`). */
type Budget = { wasmBrotli: Record<string, number>; playerJsBrotli: number };

/** Brotli size at maximum quality, the figure the budget is set in. */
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

const budget = JSON.parse(readFileSync(budgetPath, "utf8")) as Budget;
const sizes: Record<string, { raw: number; brotli: number; budget: number }> = {};
for (const [tier, limit] of Object.entries(budget.wasmBrotli)) {
	const file = tier === "base" ? "player-core.wasm" : `player-core-${tier}.wasm`;
	const wasm = readFileSync(join(core, "player-wasm", file));
	sizes[file] = { raw: wasm.length, brotli: brotli(wasm), budget: limit };
}
sizes["player JS"] = { raw: js.length, brotli: brotli(js), budget: budget.playerJsBrotli };
console.log(JSON.stringify(sizes, null, 2));

const over = Object.entries(sizes).filter(([, s]) => s.brotli > s.budget);
for (const [name, s] of over) {
	console.error(
		`${name} is ${String(s.brotli)} bytes brotli, over its ${String(s.budget)} byte budget`,
	);
}
if (over.length > 0) process.exit(1);
