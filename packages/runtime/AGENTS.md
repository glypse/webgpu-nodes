# runtime

The editor's runtime. Drawing and project time live in `$player`; this package binds them to the core's WASM, which the editor loads. `wasm-player.ts` adapts the core's `PlayerCore` and `PlayerClock` (wasm-bindgen classes) to the player's interfaces: `compileRenderPlan` and `planInput` take a render plan, and `playerClock` makes the project clock. `index.ts` re-exports `$player`, so the editor imports from this package alone.

Editor-only pieces stay here: `refresh-rate.ts` and the GPU fixture harness (`src/gpu-tests/`, exported as `$runtime/gpu-tests`). `audio-decode.ts` decodes an audio file into a core clip (WAV in the core, other formats by the browser), and `audio-source.ts` gives a block analysis as a plan's `BlockSource`. `src/live/` analyses the microphone in an AudioWorklet (exported as `$runtime/live-worklet`) and reads it back as a `BlockSource` through a ring buffer.

No Svelte.
