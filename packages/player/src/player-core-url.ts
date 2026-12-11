/**
 * A tier of the player binary: `base` is `player-core.wasm`, and each other tier is that binary
 * built with its features.
 */
export type PlayerTier = "base" | "compute" | "cpu" | "compute-cpu";

/**
 * Where each tier's `player-core` binary is, which the element fetches for the tier its export
 * names. The binaries sit in `wasm/` beside the player's JS: next to `src/` and `dist/` here, and
 * beside `js/` in an inline export.
 */
export const PLAYER_CORE_WASM: Record<PlayerTier, string> = {
	base: new URL("../wasm/player-core.wasm", import.meta.url).href,
	compute: new URL("../wasm/player-core-compute.wasm", import.meta.url).href,
	cpu: new URL("../wasm/player-core-cpu.wasm", import.meta.url).href,
	"compute-cpu": new URL("../wasm/player-core-compute-cpu.wasm", import.meta.url).href,
};
