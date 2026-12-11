/**
 * Where `player-core.wasm` is, which the element fetches to draw an export. It's the core
 * package's build output for now; the npm package ships the binary beside the player (step 19)
 * and changes this one place.
 */
export const PLAYER_CORE_WASM: string = new URL(
	"../../core/player-wasm/player-core.wasm",
	import.meta.url,
).href;
