# A CPU tier, with audio analysis first

The editor is growing from GPU-only shaders towards a TouchDesigner-like mix of GPU and CPU work. Audio analysis is the first CPU use case and the one that sets the requirements: it reads audio (a file, a video's soundtrack, a microphone) and turns it into values and textures that shaders use. Audio is only analysed here, never modified or played back through the graph.

This plan is for when that work starts. It records what the core already has, the decisions to make first, and the steps, each with what done means.

## Goal

A first slice working end to end: an audio source → its level and its spectrum → a frame value driving a uniform, and the spectrum as a 1D texture, in sync with what's heard, without glitches.

Not goals for now: audio output or effects, MIDI or OSC, arbitrary user code on the CPU, CPU image processing.

## What the core has today

- **Two rates.** Every value is either a frame value (computed on the CPU once a frame, then a uniform) or a pixel value (computed by the GPU per pixel). `frame/analysis.rs` decides which; `codegen` hoists frame values into a uniform block.
- **Two CPU executors**, both over registers of up to four components (`Lanes`):
    - `frame/compiled.rs` (`CompiledFrame`): the frame program. It runs only the steps the values asked for read, and the steps constant for the whole frame once a frame. The runtime calls it through `FrameEvaluator`, from and into typed arrays, without JSON. Its output is checked against recorded values (`tests/frame_values/`).
    - `evaluate/compile.rs` and `evaluate/program.rs`: a pixel at a time, groups inlined, repeat zones as loops, Match and Index Switch cases as blocks run only when picked, constants folded. Used only by tests (node tables, the GPU fixtures' CPU reference).
- **Node CPU behaviour** is a `Kernel` (arithmetic, run without allocating) or a `CpuFn` (a function over `Value`s, which allocates). `Kernel` variants hold function pointers.
- **State across frames** exists only on the GPU: simulation zones keep textures and values between frames.
- **Media decoding** uses mediabunny (`packages/runtime/src/media.ts`), which decodes audio as well as video.
- **The page's CSP** (`apps/web/kit.config.ts`) allows workers from `self` and `blob:`; there are no cross-origin isolation headers yet.

## Decisions to make first

### 1. A block rate

Audio adds a third rate: about 48,000 samples a second, processed in blocks of 128 (an AudioWorklet's quantum) up to 1,024 or 2,048 (an FFT window). In shader terms, a block is a dispatch whose invocations are samples instead of pixels.

The rate analysis (today frame versus pixel) gets a third rate, and rules for crossing between rates:

| From → to     | How                                                                                                          |
| ------------- | ------------------------------------------------------------------------------------------------------------ |
| block → frame | the latest value, or the peak or mean over the samples since the last frame, chosen on the node that crosses |
| frame → block | the frame's value, held for every block until the next frame                                                 |
| frame → pixel | uniforms, as today                                                                                           |
| block → pixel | through a frame value or a texture: never per pixel                                                          |

A node's rate is inferred like its type: from what it reads, with sources (an audio input) fixing it.

### 2. Arrays: channels of samples

A value is at most four components. A spectrum is 512 to 2,048 bins, and a block is 128 or more samples. TouchDesigner's CHOPs are exactly this: named channels of samples.

Proposal: a socket type for a fixed-length array of `f32`, `Channel(n)`, whose length is known when the program compiles (from the block size or the FFT size), so buffers are allocated once. Where it touches:

- `WgslType` and type resolution (`types/resolver.rs`); connection rules (a channel doesn't connect to a scalar input without a reducing node).
- The saved format and the generated JSON Schema.
- Getting it to the GPU: as a 1D texture (`r32float`, width n), which shaders already know how to sample, uploaded once a frame. A storage buffer is the alternative if textures prove awkward.

Keep `Lanes` as is for scalars and vectors; channels are a separate register kind, not wider lanes.

### 3. State per node instance

Almost every analysis node keeps state: the FFT window over the last samples, envelope followers, smoothing, onset detection against a history. Decide:

- where it lives: per instance, in the executor's state, keyed by the node's path (groups are inlined, so one group used twice keeps two states);
- when it resets: on play from the start, on a seek, and when an edit changes the node or what it reads (not when an unrelated value changes);
- that a node with state is pure given its state: `(inputs, state) → (outputs, state)`, so it's testable offline.

### 4. Threads and moving data

- The analysis of live audio runs in an AudioWorklet: a thread of its own, its own WASM instance of the core, no allocation while it runs. It receives a compiled program, never the project.
- Its results reach the frame through a ring buffer in a `SharedArrayBuffer`: the worklet writes each block's features, the frame reads the latest (or reduces those since the last frame). That needs cross-origin isolation: `Cross-Origin-Opener-Policy: same-origin` and `Cross-Origin-Embedder-Policy: require-corp` (or `credentialless`). Check what that breaks first (any cross-origin asset, embedding).
- An audio file doesn't need real time: it can be decoded with mediabunny and analysed ahead or on demand, in a worker, which also makes offline tests and seeking simple.
- Tauri, later: native audio through `cpal` runs the same Rust executor on a native audio thread, with no WASM boundary. Keeping the compiled program plain data serves both.

### 5. Operations as data

A compiled program must be plain data the worklet can receive and run without allocating:

- `Kernel` variants name their operation (an enum of ops) instead of holding function pointers.
- `CpuFn` goes for every node a CPU-rate program can contain; nodes that can't be kernels (curves, ramps, switches, texture reads) get their own step kinds.
- No `String` keys at run time: inputs and outputs are register indices.

## The executor

One executor, parameterised by its batch: a block of samples for audio, one frame for frame values, a block of pixels for the CPU reference. Columns instead of one value at a time: a step runs over the whole batch, so kernels inline and vectorise (SIMD in WASM), where today each node is one indirect call per value.

- Start from `CompiledFrame` rather than `evaluate/program.rs`: running only what's asked for, and running what's constant once, are what the block rate needs too.
- Cases (Match, Index Switch) over a batch run with masks, as a GPU runs divergent branches.
- State (decision 3) is part of the run state, next to the registers.
- Once it runs the audio slice, the frame program moves onto it, then the pixel-at-a-time evaluator, and the old executors go. Their parity checks carry over: `tests/frame_values/` for frames, the node tables for pixels.

## Nodes for the first slice

- **Audio In**: a file asset (and a video asset's soundtrack), then the microphone. Outputs a channel per block, and the sample rate.
- **Level**: RMS and peak of a block.
- **Spectrum**: an FFT (`realfft` or `rustfft`) of a window with a Hann window, magnitudes in dB or linear; a channel of bins.
- **Bands**: a spectrum reduced to N bands, logarithmic or Mel spaced.
- **Smooth** and **Envelope**: attack and release followers, for values that don't flicker.
- **Onset** and **Beat**: spectral flux against a running average; a beat phase later.
- **Channel to Texture**: a channel as a 1D texture shaders can sample.
- A small scope view in the node (a waveform or spectrum line) to see what's computed.

## Tests

- Offline: WAV fixtures in `fixtures/audio/` (sines, noise, clicks at known times, a short music loop), run through the executor with no browser, features compared with recorded values as the frame values are. Known answers where they exist: a sine's level and its spectral peak bin, the click times as onsets.
- Real time: a worklet test in the browser that runs a fixture through the live path and checks the frame sees the same features, within a block of latency.
- Allocation: a test that runs the executor with a counting allocator and asserts no allocation after the first block.

## Steps

1. **Design doc decisions.** Settle decisions 1 to 5 in this file (types, rate rules, state, threading, ops). Done when each has a chosen answer and the open questions below are answered or deferred on purpose.
2. **Ops as data.** `Kernel` without function pointers, register indices instead of names, no `CpuFn` in programs a CPU rate runs. Done when the node tables and frame snapshots pass unchanged and a program serialises.
3. **Channels.** The array type through resolving, the saved format and the schema, with no nodes using it yet beyond a test node. Done when a channel socket saves, loads and connects by the rules.
4. **The block executor.** Batched columns, state, masks; offline only. Done when Audio In (file), Level and Spectrum match the WAV fixtures and the allocation test passes.
5. **Into the frame.** Block → frame crossing, Channel to Texture, the runtime uploading it. Done when a fixture's level drives a uniform and its spectrum a texture in the browser.
6. **Live.** The AudioWorklet, the ring buffer, cross-origin isolation, the microphone. Done when the live path matches the offline features on a fixture and runs without glitches for minutes.
7. **Converge.** Frame values, then the CPU reference, on the new executor; delete `frame/compiled.rs` and `evaluate/program.rs`. Done when their parity checks pass on it.

## Decided (2026-12-15)

- **Name**: the editor calls it an **array**, the programming word, written `array<f32, 512>` in group text as in WGSL. "Channel" stays a colour's or a sound's channel. Read "channel" above as "array" for the type.
- **Sample format**: everything is resampled to 48 kHz, so FFT sizes and bands mean the same for every source. The source's channels are kept; Audio In offers a mono mix or one channel.
- **Seeking**: a file is decoded and analysed whole, ahead, in a worker when it loads; seeking reads the stored features.
- **Isolation**: `Cross-Origin-Opener-Policy: same-origin` with `Cross-Origin-Embedder-Policy: credentialless`, so cross-origin media still loads without credentials. Where `credentialless` isn't supported, the live path isn't offered; files still work.

## Open questions

- Latency versus sync: audio is heard after the output latency (`AudioContext.outputLatency`); features should be shown for the sample being heard, not the one being analysed.
- Does a block-rate value ever need to reach a pixel directly (a waveform drawn by a shader), or is a texture always enough?

## Implementation notes

Choices made while building steps 2 to 4 that the decisions above left open.

- **Ops as data (step 2)** was mostly in place: `frame-ir` already held kernels as an op enum over registers, with a postcard round trip tested. What changed: the WASM frame evaluator resolves its source slots once, and Match and Curve steps don't allocate. Color Ramp still allocates per evaluation (`graph_math`'s ramp converts its stops); it needs a scratch buffer and a `graph_math` change.
- **Arrays (step 3)**: `WgslType::Array(n)`, saved as the string `array<f32, N>`, N from 1 to 4096 (`MAX_ARRAY_LENGTH`). An array links only to an array of the same length; shaders refuse it until step 5. Array types come from node descriptors only, never the type picker.
- **Block size and rate**: a block is 128 samples (`BLOCK_LENGTH`) at 48 kHz (`BLOCK_RATE`), both constants. A block value is a column of 128 f32; a scalar per block (Level's RMS) counts as one sample when reduced.
- **Block to Frame** reduces over samples since the last frame: latest, peak (max |x|), mean.
- **Executor** (`frame_ir::block`): scalar registers of up to four lanes and column registers, steps `Load`, `Kernel` (column-wise when an input is a column), `Reduce`, `Wave`, `Hold`, `Pick` (per-sample masks for a column selector). State is per slot, kept by `run_state_from` when the node's key (its definition and its inputs' keys) is unchanged; a new run is play or seek.
- **Rate analysis** (`frame/block_rate.rs`) covers the root document only; a block value through a group is refused until groups are looked into. A non-block node with no CPU meaning counts as per-pixel; step 5 takes frame-versus-pixel from the frame value analysis.
- Level and Block to Frame are developer-only until audio reaches the editor end to end.

Step 4, second part (offline audio):

- **Decoding**: WAV only, read with `hound` (8 to 32-bit integer and float). Each file is resampled to 48 kHz with `rubato` 5's asynchronous windowed-sinc resampler (256 taps, Blackman-Harris 2 window, `process_all` so the startup delay is trimmed), which band-limits to the new Nyquist. A pure-Rust crate builds for WASM unchanged, which the browser import will need. Channels are kept; Audio In's `channel` setting takes the mix (the mean of the channels) or one channel, 1-based. Compressed formats (mp3, ogg, aac) are refused with "only WAV files can be read so far". The browser path will decode them with `AudioContext.decodeAudioData` (or WebCodecs `AudioDecoder`, which mediabunny already wraps) into the same `f32` channels, then hand them to Rust for the same resampling, so both paths share one sample format.
- **Assets**: `AssetKind::Audio` (folder `assets/audio`) and `Asset::Audio(AudioFile)` with `channels` and `duration`. An audio asset has no picture, so its width and height are 0. Import checks the file decodes.
- **Arrays of any length**: a block column has its own length. A sample column is 128, a spectrum `window / 2` bins, bands the band count. Spectrum lengths are 256, 512 or 1024 for windows of 512, 1024 or 2048, so the plan's "512 to 2,048 bins" meant the windows, not the bins.
- **Spectrum**: a Hann window (periodic) over the last `window` samples, a ring in the run's state, one FFT (`realfft`) per block. Magnitudes are scaled `2 / sum(hann)`, so a sine of amplitude A at a bin's centre reads A. Decibels are `20 log10` floored at 1e-6. The window ends at the block's last sample: a spectrum never sees the future, so a sound shows in it after it starts, and its peak lags the sound by up to about half a window. Offline analysis could shift this, but live analysis can't, so the causal form is the one kept.
- **Bands**: the power mean of the linear magnitudes over each band's bins. Edges run from 20 Hz to Nyquist, logarithmic or on the mel scale. A band with no bin centre inside takes the nearest bin, so every band has one. Bands reads its spectrum's scale from the Spectrum node it is linked to.
- **Smooth and Envelope** are one `Follow` step: a one-pole with attack and release time constants in seconds, per sample over a column, per block over a scalar. Envelope follows the magnitude. The time constants are numbers on the node, not links.
- **Onset**: the sum of the rises in magnitude since the last block (spectral flux), against a running mean (one-second time constant). It fires when the flux exceeds `threshold` times the mean and a floor, and then not again for `refractory` seconds. For clicks in silence it fires in the block each click lands in.
- **Whole-file analysis** (`frame/block_track.rs`): `analyse` runs the tier over every block of the decoded audio once and keeps the outputs named as taps. `BlockTrack::at(seconds, tap)` reads the block containing that time, so seeking reads stored features. A tier that reads frame values is refused, since a whole-file run has no frame to hold them.
- **Executor fixes that came with this**: a kernel with a column input now writes column outputs (it wrote scalars and never filled them). Frame values read through `Smooth`'s time are refused at lowering rather than silently held.
- **State**: spectrum rings, FFT plans and onset history are allocated when a run is made; `run_block` allocates nothing. The counting-allocator test covers the spectral steps too, and it is one test function, since the counter is global.
- **Fixtures**: `fixtures/audio/` holds four 0.25 s WAVs written by `cargo run -p shader-graph --example audio_fixtures`: a 1 kHz sine at 44.1 kHz, seeded white noise at 44.1 kHz, two tones at 1875 and 6000 Hz at 48 kHz, and clicks at samples 2341 and 5925 (blocks 18 and 46). Tests in `shader-graph/src/tests/audio.rs` check the level, the peak bin, the two tones, flat noise bands and the clicks against those answers. `tests/audio_features/` holds the recorded per-block features (`UPDATE_AUDIO_FEATURES=1` writes them).
- **Dev only**: Audio In, Spectrum, Bands, Smooth, Envelope and Onset are `.dev()`, as Level was. Audio In's sample-rate output isn't there yet.

Step 5, into the frame (audio drives shaders in the editor):

- **Block to Frame** is a frame source, `block:<node>`, read from its own input of the frame program's inputs: one float per node, after the textures and before the uniforms (`Program::block_base`). The block tier records each Block to Frame's stats for every block (`BlockProgram::take_block_holds`), so seeking needs no run. The value at a frame at `t` lasting `delta` reduces the blocks that ended in `(t - delta, t]` (latest, peak or mean); with none, it's the last block that ended. Only the root document's Block to Frame nodes feed frames: one inside a group isn't supported yet.
- The frame value is hoisted like any frame value (`hoist_frame_values` takes Block to Frame although it has no CPU function), so a pixel shader reads `f_<node>_value` from the frame block.
- **Array to Texture** is a texture source (`TextureSource::Array`, plan resource `array`): an r32float texture N texels wide and one row high. Each frame the player writes the block array into the data region (`writeArray`), and the backend makes the texture the first time. Shaders read it with Load Texel. Sample Texture is not supported on it yet: r32float isn't filterable on WebGPU, and sampling needs a filtering sampler.
- No compatibility requirement is needed for WebGL 2: `texStorage2D` takes R32F and `texelFetch` reads it. Uploads take a float view (a byte view is refused with INVALID_OPERATION), and draws bind a nearest sampler to 32-bit float textures, since WebGL 2 won't filter them without an extension. The audio GPU fixture passes on WebGL 2 in the browser.
- **Arrays of the analysis** reach the player through `PlayerCore.setBlocks` and `setArrays`, in the orders `blockNames` and `arraySources` give. `CompiledPlan.setBlockSource` feeds them before each frame.
- **Browser**: WAV is read by the core; other formats (MP3, Ogg, AAC) are decoded by `decodeAudioData` on an `OfflineAudioContext` and their channels go to the core, which resamples them as it does WAV (`DecodedAudio::from_channels`). The project is analysed in a worker (`analysis.worker.ts`) about 250 ms after each content change. Playback starts, stops and seeks with the transport (`AudioPlayback`, one `AudioBufferSourceNode` per audio asset, decoded once per file). While audio plays, the features are read at the project time minus `outputLatency + baseLatency`, so they match the sample heard.
- **Not done**: playback drift isn't corrected (it starts on transport actions only, so a clock that falls behind the wall clock isn't followed); features are causal, so they lag a sound by up to one block (about 2.7 ms) plus the spectrum's window; audio doesn't reach exports (`Requirement::Audio`) or the native renderer (the native GPU fixture runner skips audio fixtures); the node descriptors have no description field, so none were written.
- The GPU fixture `audio-level-spectrum` (a WAV's RMS and the bin of its tone, at two seeked frames) is checked by `/gpu-tests` in the browser, and by `the_audio_gpu_fixture_expects_the_analysis` against the Rust analysis.

Step 6, live (the microphone through an AudioWorklet):

- **Isolation**: the dev and preview servers send `Cross-Origin-Opener-Policy: same-origin` and `Cross-Origin-Embedder-Policy: credentialless` from `apps/web/vite.config.ts`, by a plugin, since `server.headers` and `preview.headers` alone didn't reach SvelteKit's responses. The release deploys to GitHub Pages (`.github/workflows/release.yaml`), which sets no headers, so the deployed editor isn't isolated and offers no live input. Serving it isolated needs a service worker that adds the headers, or another host; not done. `liveUnavailableReason()` (runtime) gives the reason in the preview.
- **Program**: `frame_ir::block::LiveProgram` is the block program, its tap registers and its sample input count, serialised with postcard; `shader-graph`'s `live_tier` lowers the root's block tier and gives the `LiveLayout` (slot length, taps, holds) as JSON. The core facade exposes both (`liveProgram`, `liveLayout`). Audio Ins read `microphone` or `file` (a new `source` setting); a project with some of each is refused, and one with none is analysed offline as before. A microphone input has no file, so the whole-file analysis reads it as silence.
- **Worklet**: crate `live-audio` (raw exports, no wasm-bindgen; frame-ir with serde, postcard, talc). `scripts/build-live-audio-wasm.sh` builds it with the `player` profile (opt-level 2) and `wasm-opt -Oz`: 355 KB raw, 105 KB brotli. A 128-sample block of the spectrum fixture takes about 15 µs. Loading a program carries each slot's state across by key (`run_state_from`), as the offline path does.
- **Ring**: a `SharedArrayBuffer` of 512 slots (about 1.4 s), each one block: the taps' values, then latest, peak, sum and count for each Block to Frame. The header holds the blocks written and the quanta the worklet missed. The reader counts overruns, including blocks written over while it read them.
- **Rate**: the context is created at 48 kHz and live input is refused at any other rate, so no resampling happens in the worklet and a block is 128 samples as offline. Each quantum is one block. The microphone is mono; every Audio In takes it.
- **Frame**: `LiveAnalysis` is the frame's block source. `snapshot()` (called at the start of each draw) takes the blocks written since the last one into the window, and `hold` reduces that window, as the offline `hold` reduces a frame's time since the last frame. `arrayAt` is the latest block. The time arguments are ignored.
- **Editor**: the preview opens the microphone the first time a project has a microphone Audio In (the browser asks permission then) and closes it when none is left. A refusal or unavailable live input shows as a notice on the preview. The context waits for the first press on the page, since a context made without a gesture stays suspended. While paused, the preview redraws at 30 Hz so a live input still changes the frame.
- **Verified**: `the_live_program_writes_the_offline_analysis_block_by_block` runs the live program block by block over `two-tones` and matches the offline spectrum and Block to Frame peak for every block. In the browser, `/live-tests` (the UI test `live.ui.ts`) feeds the same fixture through an `AudioBufferSourceNode` into the worklet: 29 of 29 non-silent snapshots match the offline spectrum at lag 0, worst difference 1.0e-5 (the browser decodes the WAV's integers a little differently). A two-minute soak (`LIVE_SOAK=120`) wrote 44,974 of about 45,000 blocks, with 0 dropped quanta and 0 ring overruns.
- **Not done**: the Audio In's file widget still shows for a microphone input; no device choice (the default input is used); no mixing of file and microphone inputs; only Chromium has been run; a soak longer than two minutes.

Step 7, converge, part 1 (frame values; the CPU reference is not converged):

- **One executor.** `frame_ir::Program` is the only executor. It is a list of steps over registers, each register one value of the batch or one value per element (`Program::lens`, the run's spans). A frame runs with a batch of one: `Program::run` is demand-driven over a `Schedule` (the steps its references read, with each pick's cases as lists under it) and keeps constant and per-frame values between frames. A block program runs every step over its batch: `run_block`. The steps are one enum: the frame kinds (kernels, reads, inputs, texel sizes, repeats, curves, ramps, switches) and the block kinds (load, reduce, wave, hold, spectrum, bands, follow, onset). Operands are one type (`In`), so a block's arguments and a frame's are the same.
- **Switches over a batch** pick per element, each element taking its own case. That is the masks the plan describes, applied element by element.
- **Frame kernels.** A kernel over a batch of one with float output runs in `exec.rs`'s `float_kernel`, which takes unary, binary and variadic kernels on f32 lanes directly. Every other kernel goes through `Kernel::apply`.
- **Sources.** A schedule lists the sources its steps read. `player-core` computes only those per evaluation; the rest of the source slots are left as they were, which `Program::run` never reads.
- **Files.** `frame-ir/src/program.rs` (steps, operands, registers, the frame run), `exec.rs` (dispatch and the frame kinds), `schedule.rs` (the steps and sources a set of references reads), `block.rs` (block kinds, `run_block`, holds, `LiveProgram`), `dsp.rs` (reductions, bands, followers, onsets and their state), `fft.rs` (the spectrum's ring). `shader-graph/src/frame/lower.rs` lowers a frame program and gives `locate_value` and `frame_source_values`; the block tier lowers to the same steps (`frame/block.rs`).
- **FFT.** `realfft` is a plain dependency of `frame-ir`. The player's module contains none of its transform code: no player program has a spectrum step, so only the drop and deserialise glue for the block types is linked.
- **Player WASM** (`player-core`, `scripts/build-player-wasm.sh`): the `player` profile at opt-level 2, then `wasm-opt -O2`. Measured with `node` 26.14 (`player_load`, `player_set_canvas`, then `player_frame` per frame, median of 3,000 frames after warm-up), on the `fixtures/perf` demo and large projects:

    | opt-level (wasm-opt) | brotli | demo µs  | large µs   |
    | -------------------- | ------ | -------- | ---------- |
    | z (-Oz)              | 66,456 | 95       | 930        |
    | s (-Os)              | 67,059 | 75       | 655        |
    | 2 (-O2)              | 73,891 | 66 to 69 | 500 to 520 |
    | 3 (-O3)              | 74,304 | 66       | 586        |

    Opt-level 2 is the smallest of the fastest builds. Native (`player_core::player::Player::frame`, release, the same projects): demo 41 µs, large 294 µs per frame. The SIMD build (`+simd128`) is 6% faster on large and 5 KB larger than the player; it isn't enabled, since browsers without SIMD couldn't load an export. The live-audio worklet's block takes about 15 µs; SIMD doesn't change that and adds 9% brotli, so it isn't used there either.

- **Player size**: `player-core.wasm` is 245,950 bytes raw and 73,891 brotli. `size-budget.json` allows 75,369 (measured plus 2%); the player JS is 20,108 brotli.
- **Where the time goes.** A frame in the large project runs about 7,000 kernel steps. On native, `exec_frame_kind` (the frame kinds, with the float kernels inlined) takes about 80% of a frame, `read_other` (operands that are constants, sources or components) about 12%, and `eval_values` about 5%. The cost is per step: each step reads and writes 40-byte `Lanes` values through the register file.
- **Not done**: lowering operands to slots when the program is built (constants and sources in the register file, no conversions between equal types), which is the next step on the profile. Batches (columns) stay on the same executor for the CPU reference.

Step 7, the CPU reference (`evaluate/program.rs`, `evaluate/compile.rs`): not converged. The plan doesn't settle four things, so it's left for a decision:

1. **Loops.** A repeat zone's count can differ per pixel. (a) Run to the largest count and freeze each element once its own count is reached (masks, as the GPU does); (b) run a loop one element at a time inside the batch; (c) refuse a loop whose count varies in the CPU reference.
2. **Switches.** (a) Evaluate every case for every element and select (masks; the block tier does this); (b) run each case only for the elements that pick it (cheaper, and it keeps a render texture or a texture read from running for pixels that don't pick it).
3. **Texture reads.** A render's texels are computed on demand, one at a time, and kept (`evaluate/texture.rs`). A batch of pixels makes each read a gather: (a) collect a batch's texel reads first, compute them, then run the batch; (b) keep reads per pixel.
4. **Node CPU behaviour.** Nodes without a kernel have a `CpuFn`, which allocates per call over `Value`. A batch could call it once per element (allocating), or each such node first becomes a kernel or a step.
