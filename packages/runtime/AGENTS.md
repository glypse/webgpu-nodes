# runtime

The editor's runtime. Drawing and project time live in `$player`; this package binds it to the core's WASM, which the editor loads: `wasmFrameValues` (`src/wasm-frame-values.ts`) evaluates frame programs, and `Renderer` (`src/renderer.ts`) is the player's renderer with it. `index.ts` re-exports `$player`, so the editor imports from this package alone.

Editor-only pieces stay here: `refresh-rate.ts` and the GPU fixture harness (`src/gpu-tests/`, exported as `$runtime/gpu-tests`).

`core-parity.test.ts` checks `$player`'s copies of core constants and helpers against the core.

No Svelte.
