# Performance baselines

What the core, the player and the GPU take on two fixed projects, to compare a change against. This file holds how each number is taken and the tables to fill in; old figures are in git. For edits in particular, see `docs/plans/faster-edits.md`.

## The projects

- **Demo** (`fixtures/perf/demo.json`): 376 nodes and 496 links in 6 documents, 109 nodes in the root. A scene a person would draw.
- **Large** (`fixtures/perf/large.json`): about 3,500 nodes and 3,500 links in 22 documents, 1,863 nodes in the root. One chain of 200 math steps, 40 short chains of 15 steps that each end in an instance of a user group, 20 short chains of 10 steps, 10 repeat zones with state items, three render textures (one feeding a copy of a group that holds a Repeat Passes loop), three standard library group instances, and a fan-in tree of add nodes into the output. The 20 user groups hold about 75 nodes each; groups 10 to 14 hold a group that holds another, so the deepest instance sits three groups in.
- The GPU fixtures `fixtures/gpu/perf-demo` and `fixtures/gpu/perf-large` draw the same projects at 1920 by 1080.

## How each number is taken

Measure on a quiet machine: parallel builds, tests or browsers double the numbers. Bun runs JavaScriptCore and the editor V8, so compare a change within the runtime it was recorded in.

### CPU, through WebAssembly

`bun nx run core:build` (rebuilds the core's WebAssembly when Rust changed), then `bun run perf` in `packages/core`. It takes about 40 s: each measurement is timed in ms over 30 runs after 3 warm-up runs, and the tables hold the medians (`scripts/perf.ts`).

- **Load**: `new GraphModel(project)`.
- **Value edit**: `setInputValue`, then what the editor recomputes: the analyses of the active document, the plan-scoped shader hash, and only the uniforms that changed when the shader didn't.
- **Connect**: a link made, then undone, again and again: undo and redo find the plan they kept.
- **Connect, new link**: a link not made in the runs just before, so the plan after it is new. It follows a value edit, so it is not a cold plan.
- **Move**: 10 nodes moved; no shader input changes.
- **Session**: 200 new links one after another, each undone. The time of the 1st, 24th and 200th (each the median of the five up to it) and the core's WebAssembly memory, which must stay level.
- **Sequences**: 30 new links, then 30 new nodes, each linked in and out: the total of each edit and the time of every step of it.

### CPU, natively

The ignored timing tests of `packages/core/crates/shader-graph/tests/it/perf.rs`, run from `packages/core/crates`:

```bash
cargo test --release -p shader-graph --test it perf:: -- --ignored --nocapture
```

`large_project_timings` is the load and edit table, `edit_step_timings` the steps of an edit, `codegen_cold_timings` a plan from nothing.

Frame values, per frame on the CPU, with every top-level reference evaluated each frame (20,000 frames):

```bash
cargo test --release -p shader-graph --test it frame_compiled::frame_evaluation_time_per_frame -- --ignored --nocapture
```

### The player's size

`bun scripts/build-player-wasm.ts`, then `bun scripts/check-player-size.ts` in `packages/core` (in Nx, `core:check-player-size`). It reports the brotli size, at maximum quality, of the player's JavaScript and of each WebAssembly tier, and fails when the JavaScript with the largest tier is over its ceiling of 150,000 bytes. Size is reported and the ceiling catches accidents; speed isn't traded for bytes.

### GPU frame time

The fixtures marked `"timed": true` print the frame time, the CPU time of encoding and submitting a frame (on WebGL2 submitting issues the GL calls) and, where the device can time passes, the time on the GPU. A frame time is the average of 40 frames, every pass drawn each time (`frameTime` in `packages/runtime/src/gpu-tests/harness.ts`).

```bash
GPU_TESTS_ONLY=perf GPU_TESTS_ALL=1 bun nx run web:ui-test-gpu-fixtures-webgpu
GPU_TESTS_ONLY=perf GPU_TESTS_ALL=1 bun nx run web:ui-test-gpu-fixtures-webgl2
```

`GPU_TESTS_ALL=1` draws fixtures whose pass an earlier run stored. The same rows are on `/gpu-tests?only=perf` of the served app. A fixture's frame on the native renderer is timed by `pass_timing::` in `packages/core/crates/player-wgpu/tests/it/pass_timing.rs`, whose header has the command.

## Machine

Fill in with each recording: CPU and GPU, operating system, Bun version, browser version, and the load average.

- Intel i5-13600KF, NVIDIA RTX 3070, Linux. 2026-12-28, Bun 1.5.0, Chrome 160.0.8195.19, load average under 4.

## CPU, WebAssembly, ms

| Measurement       | Demo | Large |
| ----------------- | ---: | ----: |
| Load              |  5.4 |  23.1 |
| Value edit        | 0.17 |  0.94 |
| Connect           |  2.9 |   7.4 |
| Connect, new link | 18.6 |  20.4 |
| Move 10 nodes     | 0.06 |  0.08 |

The session, ms and MB of WebAssembly memory (the large project's memory includes what the measurements before it left):

| Link  |         Demo |         Large |
| ----- | -----------: | ------------: |
| 1st   | 11.4 (35 MB) | 17.7 (109 MB) |
| 24th  | 10.0 (37 MB) | 18.9 (126 MB) |
| 200th |  9.6 (37 MB) | 18.9 (127 MB) |

Sequences, total ms of the edit and its recompute:

| Edit                   | Demo | Large |
| ---------------------- | ---: | ----: |
| New link (30 in a row) |  8.0 |  18.6 |
| Node added             | 0.61 |   2.6 |
| Node linked in         |  1.5 |   4.3 |
| Node linked out        |  9.2 |  18.6 |

## CPU, native

| Measurement                | Demo | Large |
| -------------------------- | ---: | ----: |
| Plan from nothing, ms      | 22.9 |  24.4 |
| Frame values per frame, µs |  2.3 |   3.1 |

## GPU, 1920 by 1080

| Fixture      | WebGPU frame | WebGPU encoding | WebGL2 frame | WebGL2 encoding |
| ------------ | -----------: | --------------: | -----------: | --------------: |
| `perf-demo`  |       1.6 ms |         0.30 ms |       1.6 ms |         0.09 ms |
| `perf-large` |       1.3 ms |         0.16 ms |      0.48 ms |         0.02 ms |

One run. On the GPU itself the demo takes 0.66 ms (WebGPU) and 0.78 (WebGL2), the large project 0.20 and 0.19.

## Player size, brotli bytes

| Artifact                    |   Size |
| --------------------------- | -----: |
| `player-core.wasm`, largest | 84,379 |
| Player JavaScript           | 31,473 |
