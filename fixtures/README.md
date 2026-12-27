# Fixtures

Tests written as data, so the Rust core and the TypeScript facade are checked the same way. A kind with a schema named below has it in `packages/core/src/wasm/format.ts` (valibot); the comments there are the specification.

- `gpu/<name>/`: a scene drawn on the GPU. `project.json` is a saved project, with no test-only node types; `expect.json` (`GpuFixtureSchema`) says the canvas, the frames drawn in order and the checks of what's read back. An image asset's picture is `fixtures/assets/images/<hash>.png`, its `hash` (the same picture in two fixtures is one file); the `file` the project names is its bundle path, with no file there. A recorded picture of an `image` check is `fixtures/assets/pictures/<hash>.rgba32f`, raw f32 RGBA, named by the check's `hash`; a `zero` check compares with black and transparent and has no file.
- `nodes/<node>.json` (`NodeTableSchema`): the agreement table of one node type or standard-library group. `cases` pin exact results, checked on the CPU and on the GPU; `sweeps` feed inputs across a canvas and compare the GPU with the CPU evaluator.
- `scenarios/`: graph-editing scenarios, a project and the commands applied to it, with the observable result.
- `compatibility/<name>/`: a saved project and the targets it can't run on. `expect.json` (`CompatibilityFixtureSchema`) gives the report `compatibility()` must return: each incompatibility with its target, requirement and nodes.
- `props/<name>/`: a saved project whose root has an interface. `expect.json` (`PropsFixtureSchema`) gives the props `props()` must return, in interface order: names, types, defaults, ranges and the binding each is written through.
- `layout/drawn-sizes.json`: the sizes the editor drew the nodes of the demo and of four standard-library groups at, by group then node id (`[id, width, height]`), read from the browser. The layout's estimate for a node the editor hasn't measured must not be smaller than these.
- `perf/`: scenes for performance baselines.
- `audio/`: WAVs with known levels, peaks and click times, written by `cargo run -p shader-graph --example audio_fixtures`.
- `frame-graph-maths/`: a project whose frame values the evaluator tests and benchmarks run.
- `traces/`: the command lists the Rust player writes for the first three frames of every `gpu/` fixture (`traces/gpu/<name>.txt`) and both `perf/` scenes (`traces/perf/`), at 60 fps from time 0, one line per command with each draw's frame and value blocks decoded. Regenerate after a change to what gets drawn with `UPDATE_TRACES=1 cargo test -p shader-graph --test it player_traces::`; without the variable the test fails when a trace differs.

Numbers that JSON can't hold are strings: `"NaN"`, `"Infinity"`, `"-Infinity"`, `"-0"`.

Runners: the browser page at `/gpu-tests` (WebGPU and WebGL 2), `cargo test -p player-wgpu` (the GPU fixtures natively), `bun test` in `packages/core` for the facade, and `cargo test -p shader-graph` for the Rust side (`tests/it/scenarios.rs`, `tests/it/nodes.rs`, `tests/it/projects.rs`, `tests/it/compatibility.rs`, `tests/it/props.rs`), `cargo test -p shader-graph --test it player_traces::` for the command traces.
