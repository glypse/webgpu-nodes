# Performance baselines

What the core and the runtime take on fixed projects, to compare a change against. Recorded 2026-12-08 on the Rust core.

## What is measured

Two projects: the demo scene (`fixtures/perf/demo.json`, a copy of `packages/core/src/scenes/default.json`) and a large synthetic project (`fixtures/perf/large.json`). The large one has about 3,500 nodes and 3,500 links across 22 documents: one linear chain of 200 math steps, 40 short chains of 15 steps that each end in an instance of a user group, 20 short chains of 10 steps, 10 repeat zones with state items, three render textures (one feeding a copy of the demo's Glow group, which holds a Repeat Passes loop), three standard-library group instances, and a fan-in tree of add nodes into the output. The 20 user groups hold about 75 nodes each; groups 10 to 14 hold a group that holds another, so the deepest instance sits three groups in.

CPU rows come from `bun run perf` in `packages/core`, timed in ms over 30 runs after 3 warm-up runs:

- **Load**: `new GraphModel(project)`.
- **Value edit**: `setInputValue`, then what the editor recomputes: the active document's analyses, the plan-scoped shader hash, and only the uniforms that changed when the shader didn't.
- **Connect**: a link made, then undone, again and again: undo and redo find the plan they kept.
- **Connect, new link**: a link not made in the runs just before, so a new plan is generated.
- **Move**: 10 nodes moved; no shader input changes.
- **Session**: 200 new links one after another, each undone. The time of the 1st, 24th and 200th (each the median of the five up to it) and the size of the core's WebAssembly memory, which must all stay level.

GPU rows are the frame time of `fixtures/gpu/perf-demo` and `fixtures/gpu/perf-large`: the project drawn at 1920 by 1080, `frameTime` averaging 40 frames, best of three rounds (`packages/runtime/src/gpu-tests/harness.ts`).

## How to rerun

- CPU, through the `$core` facade on Bun: `bun run perf` in `packages/core` (uses the release WASM build). Measure on a quiet machine: parallel builds or browsers double the numbers.
- CPU, native: `cargo test --release -p shader-graph --test it perf:: -- --ignored --nocapture` from `packages/core/crates`.
- Player core, size: `bun scripts/build-player-wasm.ts` then `bun scripts/check-player-size.ts` in `packages/core` (the ceiling is in the script: the player's JS plus its largest tier, 150,000 bytes brotli).
- Frame time: `cargo test --release -p shader-graph --test it -- --ignored --nocapture frame_compiled::frame_evaluation_time` from `packages/core/crates`.
- GPU: with the web app served (`vite preview` or the dev server), open `/gpu-tests?only=perf` at 1920 by 1200 and read the `ms a frame` and `ms encoding` of each fixture.

Bun runs on JavaScriptCore and the editor on V8, so compare a change in the same runtime it was recorded in.

## Machine

- CPU and GPU: Apple M2 (integrated GPU), 16 GB memory.
- macOS 27.2.1, Bun 1.4.5.
- Browser: the built-in browser pane of the Claude desktop app, WebGPU and WebGL2 (ANGLE over Metal).

## CPU results

Demo: 376 nodes and 496 links in 6 documents (109 in the root). Large: 3,463 nodes and 3,485 links in 22 documents (1,863 in the root). Medians in ms, `bun run perf`, which runs for about 40 s.

2026-12-23, on the machine above with Bun 1.5.0, load average about 3:

| Measurement       | Demo | Large |
| ----------------- | ---: | ----: |
| Load              |   20 |    36 |
| Value edit        |  5.8 |   9.5 |
| Connect           |  8.3 |    34 |
| Connect, new link |   33 |    52 |
| Move 10 nodes     | 0.21 |  0.40 |

The session, ms and MB of WebAssembly memory (the large project's memory includes what the measurements before it left):

| Link  |         Demo |         Large |
| ----- | -----------: | ------------: |
| 1st   | 19 ms, 60 MB | 46 ms, 151 MB |
| 24th  | 18 ms, 60 MB | 53 ms, 171 MB |
| 200th | 18 ms, 60 MB | 53 ms, 174 MB |

The script's recompute has the graph area's link and node analyses (`passLinks`, `frameValueAnalysis`, `hiddenInputs`), which run on every change of content and are most of a value edit, and a plan includes loading its player. Neither was in the figures of 2026-12-08, so the two aren't comparable: then, demo and large, Load was 12.5 and 29, Value edit 0.25 and 0.8, Connect 1.2 and 5.7, Connect, new link 18 and 20.

Native release, 2026-12-08: codegen 13.5 ms demo and 26 ms large; frame values 0.3 ms per frame on the demo; a 64 by 64 CPU evaluation of Fractal Voronoi 0.5 s.

## GPU results

Frame time at 1920 by 1080: `perf-demo` 6.3 ms, `perf-large` 1.1 ms.

Both backends, 2026-12-10, one run of the page (frame time, then the CPU time of encoding and submitting a frame; on WebGL2 submitting issues the GL calls):

| Fixture      | WebGPU frame | WebGPU encoding | WebGL2 frame | WebGL2 encoding |
| ------------ | -----------: | --------------: | -----------: | --------------: |
| `perf-demo`  |       6.4 ms |         0.54 ms |        10 ms |         0.47 ms |
| `perf-large` |       1.6 ms |        0.053 ms |       3.1 ms |        0.075 ms |

Encoding is about the same on both, so WebGL2's extra frame time is on the GPU side. `perf-large` on WebGPU varies between runs (1.1 to 1.6 ms).

With the backends carrying out `player-core`'s command list, 2026-12-12, two runs of the page:

| Fixture      | WebGPU frame | WebGPU encoding | WebGL2 frame | WebGL2 encoding |
| ------------ | -----------: | --------------: | -----------: | --------------: |
| `perf-demo`  |   6.3–6.5 ms |    0.30–0.33 ms |        11 ms |    0.30–0.34 ms |
| `perf-large` |       1.1 ms |  0.048–0.053 ms |       3.1 ms |  0.060–0.065 ms |

Encoding is faster on both backends. The page rounds frame times to two figures, so WebGL2's 11 ms against 10 ms is within that rounding.

## Player core

Recorded 2026-12-11 on the same machine. The player's frame evaluator (`packages/core/crates/player-core`, built with the `player` profile and `wasm-opt -Oz`).

Sizes, from `bun scripts/check-player-size.ts`:

| Artifact                                                       |       Raw | Brotli (max) |
| -------------------------------------------------------------- | --------: | -----------: |
| `player-core.wasm`                                             | 152,161 B |     58,137 B |
| Player JS (`packages/player`, minified, `mediabunny` external) |  89,096 B |     25,423 B |

Size is reported, and the one ceiling in `scripts/check-player-size.ts` catches accidents; speed isn't traded for bytes.

The Rust command-list player (`player_load`, `player_frame` and the plan walk) is in this WASM, and adds about 30 KB brotli to the 38 KB of the frame evaluator alone. The JS figure is the player's own code (`mediabunny` is external), so it isn't a cost of the export's WASM.

Shrinking pass (brotli, same machine): 68,258 B before, 58,137 B after, from:

- `f64::clamp` in `walk.rs`'s video time. Its panic message formats the bounds as floats, which linked the whole float formatter (`core::num::flt2dec`, about 14 KB unstripped). The replacement compares directly, with the same result for ordered bounds and NaN. About 8.6 KB brotli of the saving.
- `talc` as the WebAssembly global allocator in place of std's `dlmalloc`: about 1.4 KB brotli saved. Measured with `PLAYER_BENCH=1` (below), no slower.
- `wasm-opt -Oz --converge`: about 0.2 KB.

What is left, from `twiggy top` on a named build (`wasm-opt`, shallow bytes): `Program::exec` 12.7 KB, the postcard `load` path (the serde derives of the plan and program) about 10 KB across its visitors, `run_nodes` 4.9 KB, libm's `rem_pio2_large` 4.4 KB (trig reduction, from `sin` and `cos`), `pow` 2.2 KB, `rem_pio2` 1.9 KB, `hypot` 1.4 KB, `fma` 1.3 KB, `cbrt` 0.9 KB. `core::fmt` is down to a few KB of integer formatting for panic bounds. Monomorphisation bloat is about 0.1% (`twiggy monos`), so generics are not the lever. Getting to 50 KB would need the postcard decoder replaced by a hand-written reader, which is a larger change than this pass.

Frame time before and after this pass (`PLAYER_BENCH=1 bun test src/player-core.test.ts`, us per frame; the before builds were run twice, the after build once). The core WASM does not link `player-core`, so its column is a control for run-to-run noise:

| Project                     | Core WASM before / after | Player WASM before | Player WASM after |
| --------------------------- | -----------------------: | -----------------: | ----------------: |
| `perf/demo` (212 / 33 refs) |              5.61 / 5.56 |      9.96 to 10.08 |     9.91 to 10.01 |
| `perf/large` (52 / 7 refs)  |              4.34 / 4.33 |     10.12 to 10.15 |    10.05 to 10.06 |

Frame evaluation, every top-level reference evaluated each frame, 20,000 frames, after a warm-up of 2,000. The WASM rows include writing the inputs and reading the outputs in the `player` harness, as an exported component does.

| Project                     | Native (frame-ir, release) | Core WASM | Player WASM |
| --------------------------- | -------------------------: | --------: | ----------: |
| `perf/demo` (212 / 33 refs) |                    3.44 µs |   5.55 µs |     10.2 µs |
| `perf/large` (52 / 7 refs)  |                    3.49 µs |   4.28 µs |     10.3 µs |

The native column covers every top-level output of the program (both the whole value and its second component), so it has more references than the WASM columns, which cover only the plan's own references (resources, passes and uniforms). Compare the WASM columns with each other, and the native column with earlier native figures.

The player runs about twice as slow per frame as the core WASM on the same references. Likely causes, not yet measured: `source_lanes` builds a `Vec` each frame, and the `player` loads its inputs with a fresh `Float32Array` view each call.

### Tiers and the frame operations (2026-12-11)

`scripts/build-player-wasm.ts` builds one binary per tier. The `compute` and `cpu` features are empty, so the four binaries are the same code; sizes from `bun scripts/check-player-size.ts`:

| Artifact                       |       Raw | Brotli (max) |
| ------------------------------ | --------: | -----------: |
| `player-core.wasm` (base)      | 153,461 B |     58,631 B |
| `player-core-compute.wasm`     | 153,461 B |     58,694 B |
| `player-core-cpu.wasm`         | 153,461 B |     58,631 B |
| `player-core-compute-cpu.wasm` | 153,461 B |     58,631 B |
| Player JS                      |  69,275 B |     18,888 B |

Where the base binary's code goes, from `twiggy` on an unstripped build with names kept (`wasm-opt -g`, DWARF stripped), as shallow bytes of the code and data, which is 153,641 B in all:

- `Program::exec`, the frame executor with the node kernels and the operations inlined into it: 25,766 B, 16.8%. With `Program::run` 27,040 B, 17.6%.
- `frame_ir` in all, which adds the postcard decoding of the program (`Program`'s `Deserialize`, `In`): 47,544 B, 30.9%.
- The `kernel`, `ops` and `exec` modules by their own names: under 0.3%. The kernels and operations are inlined into `exec`, not separate functions.
- The wasm element section (the function table) is 64 bytes, so no operation is dispatched through a table.

Brotli is estimated as the raw share of the shipped size: the executor is about 9.8 KB of the 58.6 KB, and the whole of `frame_ir` about 18 KB. A `walrus` rewrite of each export's binary (from the removed web-export plan, git `9bbe6840`) would only drop operations a project doesn't use, from a table the executor doesn't have. It is not built: the operations are about 17% of the binary, and removing the unused ones would need the executor to call them indirectly, which costs run time. This build's `Program::exec` is 25.8 KB, against 12.7 KB in the shrinking pass above (2026-12-11); the decision holds at either size.

## WASM variants (2026-12-25)

Player (`player-core.wasm`, base tier) and core (`core_wasm_bg.wasm`), built with the same pipelines as the scripts, in scratch, and measured on the Linux machine (Bun and Chrome 160, 30 samples after 3 warm-up, interleaved; medians). Player: today's build (opt-level 2, `wasm-opt -O2`) is kept, since no variant is faster beyond the spread. Core: today's build is kept too. `wasm-opt -O3` is 2 to 3% faster on load and connect, at most 1.2 ms, but adds 278 KB (brotli) to the editor's first download and 51 s to every build. It could run for a release alone, once the core is split and its first part is smaller. SIMD gains 1% at most.

Player frame time, µs per frame (Bun; Chrome agrees within 3%):

| Variant        |  Demo | Large | Loop (1000 iterations) | Raw size | Brotli (max) |
| -------------- | ----: | ----: | ---------------------: | -------: | -----------: |
| today (`-O2`)  | 25.47 |  6.14 |                  0.063 |  265,986 |       78,591 |
| `-O4` on today | 25.46 |  6.19 |                  0.063 |  263,423 |       78,239 |
| `+simd128`     | 25.66 |  6.00 |                  0.063 |  264,265 |       78,708 |
| opt-level 3    | 25.61 |  6.29 |                  0.058 |  255,732 |       79,044 |
| both           | 26.37 |  6.49 |                  0.060 |  254,535 |       79,204 |

The loop project's frame is 0.06 µs, far below the others; the cause isn't investigated, so it measures little of the loop's work. Load (Bun, µs) is within the spread on demo and large for all variants. Compile in Chrome: 1.2 to 1.3 ms for every variant. Frame bytes are identical across the variants for three projects, 120 frames each.

Core (`bun run perf`, two rounds per variant, median ms; first round and second round):

| Measurement        | Today        | SIMD         | `wasm-opt -O3` | SIMD + `-O3` |
| ------------------ | ------------ | ------------ | -------------- | ------------ |
| Demo load          | 8.28, 8.25   | 8.26, 8.29   | 8.12, 8.07     | 8.07, 8.08   |
| Demo connect, new  | 37.71, 37.64 | 37.19, 37.24 | 36.94, 36.46   | 36.46, 36.56 |
| Large load         | 23.45, 23.31 | 23.20, 23.28 | 22.82, 22.58   | 22.99, 23.00 |
| Large connect, new | 48.93, 48.58 | 48.61, 49.10 | 47.77, 47.39   | 47.74, 47.48 |

Core WASM, raw / gzip -9 / brotli -11, and the build's own time (cargo and wasm-bindgen, then wasm-opt): today 30,916,598 / 8,495,263 / 5,221,619 and 65 s; SIMD 30,568,205 / 8,418,697 / 5,206,138 and 50 s; `-O3` 28,675,610 / 8,540,968 / 5,499,214, 62 s and 51 s; SIMD and `-O3` 28,363,678 / 8,460,629 / 5,464,732, 49 s and 50 s.
