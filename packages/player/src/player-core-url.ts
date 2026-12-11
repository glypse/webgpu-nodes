/**
 * A tier of the player binary: `base` is `player-core.wasm`, and each other tier is that binary
 * built with its features.
 */
export type PlayerTier = "base" | "compute" | "cpu" | "compute-cpu";

/**
 * Where each tier's `player-core` binary is, which the element fetches for the tier its export
 * names. These are the core package's build output for now; the npm package ships the binaries
 * beside the player (step 19) and changes this one place.
 */
export const PLAYER_CORE_WASM: Record<PlayerTier, string> = {
	base: new URL("../../core/player-wasm/player-core.wasm", import.meta.url).href,
	compute: new URL("../../core/player-wasm/player-core-compute.wasm", import.meta.url).href,
	cpu: new URL("../../core/player-wasm/player-core-cpu.wasm", import.meta.url).href,
	"compute-cpu": new URL("../../core/player-wasm/player-core-compute-cpu.wasm", import.meta.url)
		.href,
};
