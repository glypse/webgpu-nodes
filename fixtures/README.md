# Fixtures

Tests written as data, so the Rust core and the TypeScript facade are checked the same way. Each kind is described by a valibot schema in `packages/core/src/wasm/format.ts`; the comments there are the specification.

- `gpu/<name>/`: a scene drawn on the GPU. `project.json` is a saved project, with no test-only node types; `expect.json` (`GpuFixtureSchema`) says the canvas, the frames drawn in order and the checks of what's read back. Asset files sit at the paths their assets' `file` names, relative to the folder.
- `nodes/<node>.json` (`NodeTableSchema`): the agreement table of one node type or standard-library group. `cases` pin exact results, checked on the CPU and on the GPU; `sweeps` feed inputs across a canvas and compare the GPU with the CPU evaluator.
- `scenarios/`: graph-editing scenarios, a project and the commands applied to it, with the observable result.
- `compatibility/<name>/`: a saved project and the targets it can't run on. `expect.json` (`CompatibilityFixtureSchema`) gives the report `compatibility()` must return: each incompatibility with its target, requirement and nodes.
- `props/<name>/`: a saved project whose root has an interface. `expect.json` (`PropsFixtureSchema`) gives the props `props()` must return, in interface order: names, types, defaults, ranges and the binding each is written through.
- `perf/`: scenes for performance baselines.
- `traces/`: the command lists the Rust player writes for the first three frames of every `gpu/` fixture (`traces/gpu/<name>.txt`) and both `perf/` scenes (`traces/perf/`), at 60 fps from time 0, one line per command with each draw's frame and value blocks decoded. Regenerate after a change to what gets drawn with `UPDATE_TRACES=1 cargo test -p shader-graph --test player_traces`; without the variable the test fails when a trace differs.
- `graph-math/cases.json`: calls to the curve, ramp and colour functions of `graph-math`, each an input and its exact output (`{ function, input, output }`, in the argument order of the Rust functions). `cargo test -p graph-math` checks the file against the Rust, with `UPDATE_GRAPH_MATH=1` to rewrite it; `packages/player` runs the TypeScript functions on it, bit for bit.

Numbers that JSON can't hold are strings: `"NaN"`, `"Infinity"`, `"-Infinity"`, `"-0"`.

Runners: the browser page at `/gpu-tests` (WebGPU), `bun test` in `packages/core` for the facade, and `cargo test -p shader-graph` for the Rust side (`tests/scenarios.rs`, `tests/nodes.rs`, `tests/projects.rs`, `tests/compatibility.rs`, `tests/props.rs`), `cargo test -p graph-math` (`tests/parity.rs`) and `bun test` in `packages/player` for `graph-math`, and `cargo test -p shader-graph --test player_traces` for the command traces.
