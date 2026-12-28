# core

The headless graph model: documents, groups, repeat zones, type inference, connection rules, undo history, codegen and the standard library. The rules live in Rust, in `crates/`, and this package is a TypeScript facade over the WebAssembly build of them, so every front end and test behaves the same.

## Layout

- `crates/shader-graph`: the model and every analysis. Its `AGENTS.md` maps the modules.
- `crates/graph-math`: colour, curve and ramp maths.
- `crates/frame-ir`: the one CPU executor: frame values, blocks of audio samples, and batches of pixels for the CPU reference (`docs/plans/cpu-tier.md`).
- `crates/player-plan` and `crates/player-core`: the plan a player draws and the player that records each frame as a command list. `crates/wasm` links the player into the editor's WASM. `player-core` also builds as its own module, `player-wasm/player-core*.wasm` (`bun scripts/build-player-wasm.ts`, one binary per tier: `player-core.wasm` is the base, `-compute` adds the compute features, `-cpu` and `-compute-cpu` build with the `cpu` feature, which has no effect yet), which exports load a `project.bin` (`player-plan`'s `file` module defines it) and read the command list from; `scripts/check-player-size.ts` reports their sizes and checks the player's JS plus its largest tier against one ceiling (150,000 bytes brotli).
- `crates/group-builder`: describes node groups in Rust (`GroupBuilder`, ids, errors), shared by the standard library and group text (`crates/group-text`). Its `AGENTS.md` covers the builder.
- `crates/group-text`: the group text language: lexer, recovering parser, lowering to the builder, edits, completions, and the analysis the editor and language server read (`analysis`, `workspace`). Its `AGENTS.md` has the layout; the language is specified in `docs/group-text.md`. `crates/group-text-lsp`: `wgn-lsp`, the stdio language server over that analysis (`cargo build -p group-text-lsp`).
- `crates/mcp-server`: `webgpu-nodes-mcp`, a stdio MCP server that edits and renders projects natively (shader-graph and player-wgpu linked in, no WASM). Its `AGENTS.md` covers the layout and `SKILL.md` the agent workflow.
- `crates/live-audio`: the AudioWorklet's WASM module, which runs the block tier on live input (`bun nx run core:build-live-audio-wasm`, which `web:build` depends on).
- `crates/player-wgpu`: the native renderer: executes the command list with wgpu, offscreen or on a caller's surface. Its `AGENTS.md` covers the layout.
- `crates/stdlib`: builds the standard library from its group text sources into `crates/shader-graph/src/library/*.json`. Its `AGENTS.md` covers the sources.
- `crates/graph-layout` (ELK) and `crates/export-print` (Oxc): the code the core's WASM leaves out, each also a WASM module of its own (`graph_layout_bg.wasm`, `export_print_bg.wasm`, built with the core by `bun scripts/build-wasm.ts`) that `src/wasm/modules.ts` loads when the browser is idle or at first use. `GraphModel.layout` and `GraphModel.exportProject` are async for that. Each crate takes and gives plain data, so the types compiled twice stay few; a crate that depends on `shader-graph` for the WASM core sets `default-features = false`, or the features come back.
- `crates/size-class-alloc`: the core WASM's global allocator: pages of 64 KB with a free list each, by size class up to 1 KB, over dlmalloc for the rest.
- `crates/wasm`: `wasm-bindgen` bindings, the only crate the browser loads at start. Build with `bun scripts/build-wasm.ts`, which writes `wasm/`. Rebuild after any Rust change: the TypeScript tests load that build.
- `src/wasm/`: the facade. The files whose names don't say enough:
    - `init.ts` loads the WebAssembly core (top-level await), so everything below reads synchronously. `modules.ts` loads the layout engine and the code printer on first use.
    - `model.ts`: `GraphModel`. Commands go in as JSON through `apply`; each returned patch updates a mirror of the project, and analyses are queried on demand and cached until a patch changes them.
    - `static.ts`: the node registry, standard library, default settings, screen and scene, and the limits and enumerations, all read from the core.
    - `runtime.ts`, `plan.ts`, `render-plan.ts`: the render plan types and the helpers the runtime uses on them. `plan.ts` holds the plan's shapes only, with no WASM import, so the player's published types can copy them; `render-plan.ts` is `RenderPlan`, which carries its frame program and its `player` as WASM handles, which the caller frees.
    - `player.ts`: the project clock the player plays.
    - `color.ts`, `curve.ts`, `ramp.ts`, `frames.ts`, `rules.ts`, `bundle.ts`, `assets.ts`: the maths and rules of curves, ramps, frame boxes, node data, bundles and asset files, each a call into the core.
    - `wire.ts`: the wire types the core writes.
    - `format.ts`, `node-graphs.ts`, `scenario.ts` and their `*.test.ts`, and `compatibility.test.ts`: the shared fixtures in `/fixtures`, run through the facade. Rust runs the same fixtures.
- `src/screen/` (the layout of panels), `src/types/` (value and descriptor types, input controls), `src/graph/values.ts` and `editing.ts`, `src/catalog/add-menu.ts` (menu sections and highlighting): TypeScript helpers with no graph rules. Anything that decides a rule goes to Rust.

## Rules

- A graph edit or rule belongs in `crates/shader-graph`. To expose one to the editor, add a command or query in `crates/wasm`, and call it from `model.ts`. Don't write a second copy in TypeScript.
- Keep the facade thin: it parses what the core writes, mirrors patches and caches queries. It doesn't validate or derive.
- Static data comes from `static.ts`, read from the core. A new enumeration or limit is added to `constants()` in `crates/wasm`.
- The default scene is `src/scenes/default.json`, a JSON import.
- Tests: `bun nx run core:test` runs the Bun tests and every crate's `test-rust` (nextest: install with `cargo binstall cargo-nextest`), each cached on its own. The root `AGENTS.md` says what to run while editing. The workspace has no doctests, so nextest runs everything. Scenarios and node tables are the shared fixtures; the facade and the Rust crates must pass them.
- Lint: `bun nx run core:lint` runs `cargo fmt --check` and clippy with `-D warnings` alongside the TypeScript lint. `core:lint:fix` applies the fixes.

## Boundary and performance

- Commands, queries and results cross as JSON strings, not `serde-wasm-bindgen` objects: `JSON.parse` of a string is faster than building objects field by field, and patches keep the strings small.
- Each `apply` returns its result plus what changed: per document, the nodes and edges added or changed (whole objects) and the removed ids, found from per-node and per-edge revisions; settings, assets, selection, navigation and history counts when they changed.
- A plan's frames are decided in Rust. The runtime gets a `PlayerCore` handle per plan, records each frame into linear memory and reads the command list through typed-array views, with no JSON per frame.
- Speed over size: a large WASM build is acceptable, a slow one is not. Never trade runtime speed for size. Add a dependency when it is genuinely useful or reduces the code we own; build time and bundle size are not reasons to avoid one.
- Long commands: run cargo in the foreground with a long timeout, or in the background and wait for its completion notice. Don't poll with `sleep` loops.
