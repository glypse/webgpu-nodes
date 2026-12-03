# Porting the core to Rust

The TypeScript core in `src/` is the reference for behaviour. The Rust crates in `crates/` started as a copy of an older native port and are brought to parity with it, then replace it. Gap reports per area are in `docs/plans/rust-port-gaps/`.

## Crates

- `crates/shader-graph`: the model, types, nodes, zones, passes, frame values, CPU evaluator, codegen, library, layout, catalog, assets.
- `crates/graph-math`: colour, curve and ramp maths.
- `crates/stdlib`: the standard library builder (a binary). It writes the library JSON.
- `crates/wasm`: `wasm-bindgen` bindings, the only crate the browser loads.

## Rules

- Parity with the current TS, observable behaviour first. Where TS and Rust differ, TS wins, except for the decisions below.
- Decided exceptions:
    - Curves are solved in closed form, on the CPU and in the generated WGSL.
    - History: one step per command; drags fold into one step between a begin and an end gesture. Cameras and selection are not in history.
    - Rust's stricter validation stays (dangling group refs, cross-definition node ids), and its fixes: reroute depth guard, unique custom socket names, unique "Group N" labels, render texture format validation.
    - Library refs follow TS while archived versions are off: a ref to an older version of a library entry resolves to its latest version and is reported as outdated; only unknown ids are errors.
    - Rust stdlib groups that use fewer nodes than TS keep their shape (Gaussian blur, OKLch gamut map, lattice gradient, OpenSimplex 3D, Voronoi edges). Box Blur follows TS (one Repeat Passes zone).
- Integers wrap like WGSL, never saturate; conversions read the source type (`to-uint(-1)` is 4294967295).
- The saved format is TS's: `fixtures/schema/project.schema.json` and `src/graph/schema.ts`. Field names, optional fields and their absence must match, so files written by either load in the other.
- Order: anything that reaches output (codegen, plans, uniforms, lists sent to the editor) iterates in insertion order (`IndexMap`/`Vec`), never `HashMap` order. `BTreeMap` only where TS sorts.
- No recursion along chains of links: graphs have chains of thousands of nodes, and WASM's stack is small. Use explicit stacks, as TS's `visitUpstream` does.
- Ids come from an injectable source: sequential (`id1`, `id2`, ...) in tests and scenarios, random UUIDs in the app.
- No `unsafe`, no `unwrap` on data from files or commands; return errors.
- Comments explain why, never restate the code (see the root `CLAUDE.md`).

## Tests

Fixtures in `/fixtures` are the shared tests. Rust runs them as integration tests in `crates/shader-graph/tests/`:

- `scenarios.rs`: `fixtures/scenarios/*.json`.
- `nodes.rs`: the `cases` of `fixtures/nodes/*.json` on the CPU evaluator.
- `projects.rs`: every project in `fixtures/` loads, validates and round-trips.

Run: `cargo test -p shader-graph` from `packages/core`. WASM build: `cargo build -p core-wasm --target wasm32-unknown-unknown --release`.

## The WASM boundary

Rust owns the model. `$core` stays a TypeScript package, but its `GraphModel` becomes a thin wrapper:

- **Commands in.** `apply({ kind, args })`, the same shape as `src/graph/commands.ts`, serialised as JSON. Rust dispatches by `kind`, deserialising `args` as a tuple.
- **Patches out.** Each `apply` returns its result plus what changed: per document, the nodes and edges added or changed (whole objects) and the ids removed, found by per-node and per-edge revisions; settings, assets, selection, navigation and history counts when they changed. The wrapper writes them into its mirror (Svelte state in the editor), so reads of documents, nodes and settings stay plain JS reads.
- **Analyses on demand.** Types, zones, frames, pass and frame-value analyses, unavailable links, the shader hash and the render plan are fetched when asked for and cached by the wrapper until a patch bumps the revision they depend on.
- **Per frame.** A plan's frame program stays in Rust: the plan's JSON carries no program, and the runtime gets a handle to it (`FrameProgram`). It evaluates through one `FrameEvaluator` per program, one call per set of values read together, from and into typed arrays, with no JSON per frame.

JSON crosses the boundary rather than `serde-wasm-bindgen` objects: `JSON.parse` of a string is faster than building objects field by field, and patches keep the strings small.

## Running long commands

Run cargo in the foreground with a long timeout, or in the background and wait for its completion notice. Never poll with `sleep` loops. Agents working at the same time each use their own `CARGO_TARGET_DIR`, so one build doesn't wait on another's lock.

## Speed over size

The editor is a web app, not a website: a large WASM is acceptable, a slow one is not. Never trade runtime speed for size.
Add a dependency whenever it is genuinely useful or reduces the code we own; build times and bundle size are not reasons to avoid one.
