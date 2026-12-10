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

GPU rows are the frame time of `fixtures/gpu/perf-demo` and `fixtures/gpu/perf-large`: the project drawn at 1920 by 1080, `frameTime` averaging 40 frames, best of three rounds (`packages/runtime/src/gpu-tests/harness.ts`).

## How to rerun

- CPU, through the `$core` facade on Bun: `bun run perf` in `packages/core` (uses the release WASM build). Measure on a quiet machine: parallel builds or browsers double the numbers.
- CPU, native: `cargo test --release -p shader-graph --test perf -- --ignored --nocapture` from `packages/core/crates`.
- GPU: with the web app served (`vite preview` or the dev server), open `/gpu-tests?only=perf` at 1920 by 1200 and read the `ms a frame` and `ms encoding` of each fixture.

Bun runs on JavaScriptCore and the editor on V8, so compare a change in the same runtime it was recorded in.

## Machine

- CPU and GPU: Apple M2 (integrated GPU), 16 GB memory.
- macOS 27.2.1, Bun 1.4.5.
- Browser: the built-in browser pane of the Claude desktop app, WebGPU and WebGL2 (ANGLE over Metal).

## CPU results

Demo: 376 nodes and 496 links in 6 documents (109 in the root). Large: 3,463 nodes and 3,485 links in 22 documents (1,863 in the root). Medians in ms, `bun run perf`.

| Measurement       | Demo | Large |
| ----------------- | ---: | ----: |
| Load              | 12.5 |    29 |
| Value edit        | 0.25 |   0.8 |
| Connect           |  1.2 |   5.7 |
| Connect, new link | 18.2 |    20 |
| Move 10 nodes     | 0.13 |  0.33 |

Native release: codegen 13.5 ms demo and 26 ms large; frame values 0.3 ms per frame on the demo; a 64 by 64 CPU evaluation of Fractal Voronoi 0.5 s.

## GPU results

Frame time at 1920 by 1080: `perf-demo` 6.3 ms, `perf-large` 1.1 ms.

Both backends, 2026-12-10, one run of the page (frame time, then the CPU time of encoding and submitting a frame; on WebGL2 submitting issues the GL calls):

| Fixture      | WebGPU frame | WebGPU encoding | WebGL2 frame | WebGL2 encoding |
| ------------ | -----------: | --------------: | -----------: | --------------: |
| `perf-demo`  |       6.4 ms |         0.54 ms |        10 ms |         0.47 ms |
| `perf-large` |       1.6 ms |        0.053 ms |       3.1 ms |        0.075 ms |

Encoding is about the same on both, so WebGL2's extra frame time is on the GPU side. `perf-large` on WebGPU varies between runs (1.1 to 1.6 ms).
