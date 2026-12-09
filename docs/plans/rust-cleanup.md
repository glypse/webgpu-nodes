# Cleaning up after the Rust port

The core was ported from TypeScript fast, by many agents, against a parity target. It works and is faster than TS, but much of it still reads as a translation: string ids everywhere, JSON values inside the core, closures in what should be data, five places that each compile the graph, and comments that point at TypeScript files that no longer exist. The next big step is CPU computation (a TouchDesigner-like runtime), which raises the cost of all of that. This plan reworks the code without adding features. Performance decides every trade-off.

Findings come from three audits (Rust leftovers of TS, Rust idioms and hot paths, the TS facade and boundary), recorded 2026-12-03.

## Decisions

- **No compatibility.** Ids, library versions and wire shapes may change; the repo's JSON is regenerated. No migration code.
- **One copy of every rule.** If Rust has it, TypeScript calls it. Exceptions stay TS only where they are the faster choice: the screen layout and presentation helpers that run on every pointer move with no graph rule in them.
- **Strings at the boundary only.** Inside the core, ids are interned integers and kinds are enums; strings exist in saved files and in the JSON the facade reads.
- **Data, not closures.** Node behaviour on the CPU is an enum of operations the executors match on, so programs serialise and need no registry to be restored.
- **No recursion along links** anywhere, including texture and render-texture chains: WASM's stack is small and chains can be 2,000 long.
- **Measure.** Every phase reports `bun run perf` in `packages/core`, the native `tests/perf.rs` timings and the CPU sweep bench, before and after.

## Phase A: hygiene (small, parallel)

1. **Docs and comments.** Remove every reference to the TS origin from code comments, tests and `AGENTS.md` files (≈80 sites; deleted files like `model-base.ts`, "as TS does", "ported from"). Retired `packages/core/PORTING.md`: its rules now live in `packages/core/AGENTS.md` (boundary, performance, long commands) and `packages/core/crates/shader-graph/AGENTS.md` (ordering, recursion, ids, integers). Archived `rust-port-gaps/` under `docs/plans/done/`. Fix `packages/core/README.md`, `packages/runtime/README.md` and `fixtures/README.md`, which describe APIs that no longer exist.
2. **Dead code.** Unreferenced Rust `pub fn`s (`delete_edges`, `drop_nodes`, `group_by_heading_and_section`, `move_handle`, `set_color_ramp_gesture`, `try_connect`, `type_set_of`, `with_component`, `with_default_type`), unused TS exports (`debugScene`, `NODE_CATEGORIES`, `SAMPLER_FILTERS`, `SAMPLER_ADDRESSES`, `CATEGORY_LABELS`, `withDefaults`, `wgslTypeName`, `convertColorMode`), and `export *` in `src/index.ts` narrowed to what consumers use.
3. **Dependencies.** Replace `kurbo` with a small cubic Bézier module in `graph-math`. Move `tempfile` to stdlib's dev-dependencies. Replace stdlib's hand-written JSON parser and printer (`stdlib/src/json.rs`) with serde_json.
4. **Bugs found.** `stdlib/src/files.rs` `scenes_dir()` points at a folder that doesn't exist, so shipped scenes never get their library refs updated. `updateSettings` drops invalid settings silently; `to_json` turns serialisation errors into `null`.
5. **Small idioms.** `Mutex` → `RefCell`/`Cell` in the single-threaded core (11 fields, 45 lock sites). `HashMap`/`HashSet` → Fx everywhere they're lookups only. `String` errors → `thiserror` enums. `zones.rs`'s hand-rolled `OrderedMap`/`OrderedSet` → `IndexMap`/`IndexSet`. One topological sort instead of two (`zones.rs` and `codegen/generate.rs`). Rename `js_min`/`js_max`/`js_pow` after the semantics they pin (the node tables and GPU agree on them), not after JavaScript.
6. **Facade caches.** `model.ts` keys node-level memos on one version bumped by every patch (pan, selection, history included): key them on content and structure counters and prune removed ids. Frame analysis ignores positions, so key it accordingly. Cache the add-menu catalog in Rust and return result keys and highlight ranges instead of rebuilding it per keystroke (23 ms for a one-letter search on the large scene today).
7. **Runtime per-frame allocations.** `plan-walk.ts` string keys per pass per frame, object spreads and per-draw maps in `program.ts`, typed-array views and `Object.entries` per draw in `uniforms.ts`, `Array.from` in `ref()`.

## Phase B: a typed boundary

1. **Commands and queries as enums.** `#[serde(tag = "kind", content = "args")] enum Command` and `enum Query` replace the 497-line string `match` in `commands.rs` and the 300-line one in `queries.rs`, with arguments as typed structs instead of `serde_json::Value` round trips (`updateNodeData` serialises the whole node data per edit today). `planUniformChanges`, which mutates a baseline, becomes a command.
2. **Generated TS types for everything that crosses.** Turn on ts-rs `serde-compat` (generated types show Rust field names today where serde renames them), export commands, queries, results, patches, the render plan and frame program shapes, and delete the hand-written copies (`wire.ts`, `plan.ts`, parts of `model.ts`, `src/types/descriptors.ts`). `Command.args: unknown[]` and `apply(): unknown` become exact types.
3. **One schema source.** Generate the project JSON Schema from the Rust types (`schemars`) and delete `src/wasm/schema.ts`'s valibot copy of rules Rust already enforces (asset names, socket names, ramp ids).
4. **Colour maths.** `src/color/*` copies `graph-math`'s colour conversions line for line. Export them from WASM and delete the TS copy (one call per pointer move is fine, as curves and ramps already do).
5. **Library versions.** Versions are cyrb53 over a JavaScript-style `stableStringify` with JS number formatting and UTF-16 key order, emulated in Rust. Replace with xxh3 over the canonical serde serialisation, regenerate the library and every project in the repo. Name lengths count Unicode scalar values, not UTF-16 units.

## Phase C: one IR for the GPU, the CPU and frame values

Today the graph's semantics are implemented five times: WGSL emission (`codegen/generate.rs`), the compiled CPU evaluator (`evaluate/compile.rs` + `program.rs`), the frame-value compiler and analysis (`frame/program.rs`, `frame/analysis.rs`), the frame interpreter (`FrameValues`) and the compiled frame executor (`frame/compiled.rs`). Fallback, Match and Index Switch case choice, Width Switch, zone items and texture reads are each re-implemented in four to seven modules.

1. **Lower once.** A lowering pass turns (project, output, options) into a typed IR: interned node and handle ids, a `NodeKind` enum for built-in nodes, resolved types, groups flattened per instance, zones and cases as explicit blocks, textures as explicit resources, frame-tier versus pixel-tier on every value. All walks use one prebuilt adjacency (`Vec<Vec<u32>>`) and explicit worklists.
2. **Three backends on it.** The WGSL emitter, a CPU executor and the frame executor consume the IR. Frame values are the CPU executor run on the frame tier. The frame interpreter goes.
3. **Operations as data.** Node CPU behaviour is an enum (`Kernel` for arithmetic, plus variants for curves, ramps, switches, fallback, texture reads); no `CpuFn` closures, no `restore_evaluators`.
4. **Batched execution.** The CPU executor runs blocks of pixels per step over columns (`[f32; N]` or `[f64; N]` lanes), with masks for lazy cases, so operations inline and vectorise instead of one indirect call per pixel per node.
5. **Dense textures.** CPU textures are row-major buffers filled block by block, not a hash map of per-texel vectors.
6. **No recursion.** Texture resolution (`passes/sources.rs` `output_rc` → `compute_output` → `input_rc`) and render-plan building (`codegen/plan.rs` `visit`) become worklists; a 2,000-link texture chain test runs in WASM.
7. **One cache abstraction.** A `Memo` keyed by revision or content fingerprint replaces the fifteen-odd memo structs, with interned keys instead of `format!` strings.

The parity tests gate this phase: node tables, `tests/frame_compiled.rs`, GPU fixtures in the browser, scenarios, plans.

## Order

A runs first, in parallel by area. B follows (the command enum and generated types touch the facade and editor). C last, in steps: lowering + WGSL backend first (checked by plans and GPU fixtures), then the CPU backend (node tables, sweep bench), then frame values (frame parity test), then deleting the old paths.

### Phase C steps

Each step is small enough for one agent and is gated on its own (cargo tests and clippy, Nx check/lint/test, GPU fixtures, perf, UI tests), then committed.

1. **Local wins that don't need the IR.**
    - C6: `codegen/plan.rs` `visit` on an explicit stack; a test builds a plan for a 2,000-pass chain on a small thread stack.
    - C5: `CpuTexture` keeps a dense `Vec<f32>` (row-major, 4 lanes) plus a filled bitmap instead of a hash map of `Vec<f64>`; mips fill from their parent's buffer. Gated on node tables and the sweep bench.
2. **The IR, read-only.** `ir/` module: `lower(project, output, options) -> Ir` with interned ids (`NodeId(u32)`, `HandleId(u32)`), a `NodeKind` enum for built-ins (`Custom`/`Group` for the rest), resolved types, groups flattened per instance, zones and cases as blocks, one adjacency. Nothing consumes it yet; a test lowers every fixture and scene and checks counts against the graph.
3. **WGSL on the IR.** `codegen/generate.rs` reads the IR instead of walking documents. Gated on plans (byte-identical WGSL) and GPU fixtures.
4. **Kernels.** Node CPU behaviour as a `Kernel` enum over the IR (`nodes/cpu.rs` closures go), executed one value at a time first. Gated on node tables.
5. **Batched CPU executor.** Columns of 64 lanes with masks for cases; replaces `evaluate/compile.rs` + `program.rs`. Gated on node tables and the sweep bench (target: 10x on Fractal Voronoi).
6. **Frame values on the executor.** The frame tier runs on step 5's executor; `frame/program.rs`, `frame/compiled.rs` and the interpreter go. Gated on `tests/frame_compiled.rs` and perf.
7. **Memo.** One `Memo<K, V>` keyed by revision or fingerprint, interned keys; the remaining memo structs go.
