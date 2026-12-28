# runtime

The editor's runtime. Drawing and project time live in `$player`; this package binds them to the core's WASM, which the editor loads. `wasm-player.ts` adapts the core's `PlayerCore` and `PlayerClock` (wasm-bindgen classes) to the player's interfaces: `compileRenderPlan` and `planInput` take a render plan, and `playerClock` makes the project clock. `index.ts` re-exports `$player`, so the editor imports from this package alone.

Editor-only pieces stay here: `refresh-rate.ts` and the GPU fixture harness (`src/gpu-tests/`, exported as `$runtime/gpu-tests`). `audio-decode.ts` decodes an audio file into a core clip (WAV in the core, other formats by the browser), and `audio-source.ts` gives a block analysis as a plan's `BlockSource`. `src/live/` analyses the microphone in an AudioWorklet (exported as `$runtime/live-worklet`) and reads it back as a `BlockSource` through a ring buffer.
`src/live/recording.ts`: `LiveRecorder` rounds the live source to f32 while recording (so a playback is bit for bit what was drawn), collects a frame's values by project time for each name the graph read and `finish()`es to the `frame-ir` recording bytes (`encodeRecording`); `RecordedInputs` plays a recording back as a `FrameInputs` source (`frame-ir`'s `Playback`: levels, events and sums by the time since the previous frame, `seek()` for a jump), one `advance(time)` for each project frame.

No Svelte.
