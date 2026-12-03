> Record of the Rust port, finished 2026-12. Kept for reference; the code and the AGENTS files are the current source.

# Fixtures, Rust tests and the `$core` API surface

Read-only investigation. Paths: `R` = `/Volumes/T7WA/GitHub/webgpu-nodes`, `G` = `/Volumes/T7WA/GitHub/webgpu-nodes-gpui`.

## Summary

- Fixture inventory: 101 GPU folders (`R/fixtures/gpu`), 42 scenarios, 136 node tables of which 32 are skipped (`R/fixtures/nodes`, 529 cases, 423 sweeps), 2 perf scenes. GPU check kinds: 134 `pixels`, 12 `flow`, 20 `cpu` (only in `gpu/`); the 423 sweeps add a `cpu` check each on the GPU side.
- The CPU side a Rust harness must run is: scenario commands and observations (`scenario.ts`), node-table cases evaluated by the full CPU evaluator (`testing/evaluate.ts`, 857 lines), and project validity (`graph/schema.ts` plus `validate.ts`). The GPU side is noted only.
- The `$core` boundary is 219 imported symbols (66 files). `GraphModel` is consumed by the editor through one reactive subclass (`GraphManager`) that every component gets via `getGraphManager()`. Edits go through a single `graph.apply(command)` (155 call sites). Reads are about 20 state members plus a handful of analyses.
- Codegen (`generateRenderPlan`, `planUniforms`, `reachableShaderHash`) takes the live model object, not data: `CodegenGraph` is a `Pick<GraphModel, ...>` (`R/packages/core/src/codegen/generate.ts:394`). That is the largest boundary decision.
- Of 387 `#[test]`s in `G/crates/shader-graph`, most of the `src/tests/*` files re-state scenarios or GPU fixtures at a finer grain. The ones worth keeping as Rust unit tests are the internal-analysis, numeric-semantics and validation ones (section B).

---

## A. Fixtures

### A.1 Layout and formats

| Kind       | Where                                                                                                              | Schema (valibot)                                                 | Count                                               |
| ---------- | ------------------------------------------------------------------------------------------------------------------ | ---------------------------------------------------------------- | --------------------------------------------------- |
| GPU scene  | `fixtures/gpu/<name>/{project.json,expect.json,assets/...}`                                                        | `GpuFixtureSchema`, `R/packages/core/src/fixtures/format.ts:118` | 101 folders; 9 with more than one frame; 18 `timed` |
| Node table | `fixtures/nodes/<node>.json`                                                                                       | `NodeTableSchema`, `format.ts:194`                               | 136 files; 32 with `skip`                           |
| Scenario   | `fixtures/scenarios/<name>.json`                                                                                   | `ScenarioSchema`, `R/packages/core/src/fixtures/scenario.ts:81`  | 42                                                  |
| Perf       | `fixtures/perf/{demo,large}.json` (CPU, `R/packages/core/scripts/perf.ts`), `fixtures/gpu/perf-{demo,large}` (GPU) | `GraphProjectSchema`                                             | 2 + 2                                               |
| Schema     | `fixtures/schema/{project,groups}.schema.json`                                                                     | generated, `R/packages/core/scripts/schema.ts`                   | 2                                                   |

Both JSON Schemas are generated from valibot; the Rust port should validate against them and then apply the rules in `R/fixtures/schema/README.md` that JSON Schema cannot express (WGSL socket names, ramp stop ids, layout rect ordering, asset mime/file rules, UTF-16 string lengths, finite numbers, graph-level `projectIssues`).

Number encoding (`format.ts:13-29`): `"NaN" | "Infinity" | "-Infinity" | "-0"` as strings. `-0` is pinned: a `+0` result is "off" when `-0` is expected (`fixtures.ts:141`).

### A.2 Node tables (`fixtures/nodes`), CPU side

Schema `format.ts:194-202`. Fields: `node`, `skip?`, `note?`, `cases[]`, `sweeps[]`. Each node table also carries its own `settings`, `types`, `values`, `data`, `colorSpace` setup (`NodeSetupSchema`, `format.ts:147-157`).

**Case** (`NodeCaseSchema`, `format.ts:163-171`): `inputs: {handle: [[ExactNumber...], ...]}`, `output`, `expect: ExactNumber[]`, optional `tolerance`, `note`, plus setup.

- Each input value list is wired as one `declare` node per value, of the input's resolved type (`node-graphs.ts:8-22` `constantWire`; several lists = several links for a list input).
- Checked on the CPU in `nodes.test.ts:114-120` with `evaluate(model, "subject", output, colorSpace)` (`testing/evaluate.ts:168`). Exact comparison is `Object.is` (NaN equals NaN, `-0` distinct from `+0`); with tolerance, `withinTolerance` (`nodes.test.ts:25-31`) is "off only when past both abs and rel*|expected|".
- Also rendered as a 1x1 GPU fixture whose single pixel is the value rounded to f32 with w=1 (`node-graphs.ts:167-173`, `casePixel`).

**Sweep** (`NodeSweepSchema`, `format.ts:178-187`): `inputs` is a `Feed` or a list of `Feed`s. `Feed` (`format.ts:140-143`) is `constant` (`value: ExactNumber[]`) or `uv` (`from`, `to` as finite numbers). `uv` builds `from + (to-from) * t` per component with `t` = UV x, y, 1-x, 1-y (`node-graphs.ts:98-148`), converted by To Int/To Uint/To Bool for integer and bool types.

- CPU side: no CPU value is pinned. `nodes.test.ts:123-131` (`expectBuilt`) only requires the project to build and every fed input and output to resolve to a non-texture type.
- GPU side: a 16x16 canvas, one `cpu` check comparing every `stride`th pixel against the CPU evaluator (see A.4).

**Skip**: 32 tables. Reasons: texture reads (about 20: `std-*` blur, flow, warp, sample-cubic, texture-size, sample-texture, load-texel, image-gradient...), no CPU value (`frag-output`, `layout-frame`, `render-texture`, `custom-wgsl`, `image`, `video`, `match`), the frame clock (`time`, `delta`), a group (`node-group`, tested through the std-* tables), and dev aids (`test-runtime-error`, `test-invalid-wgsl`). `nodes.test.ts:81-87` also asserts a skipped table has no cases or sweeps.

**Harness obligations for Rust (per table)**

1. Enumerate the node registry and the standard library; every registered node and every library group id must have a file named after it, and the file's `node` must equal its name (`nodes.test.ts:61-78`).
2. For a std-* group (name starts with `std-`), resolve socket labels to handles via the library entry (`node-graphs.ts:194`, `libraryEntry`, `libraryHandle`).
3. Build the project (`testing/graph.ts` `rootProject`, `TestNode`, `TestEdge`), with `subject` as the node under test and a `frag-output` root.
4. Evaluate on the CPU exactly as `evaluate` does, including `colorSpace` (default srgb).

### A.3 Scenarios (`fixtures/scenarios`), CPU side

Runner: `R/packages/core/src/fixtures/scenarios.test.ts`, with `scenario.ts` providing `observe`, `project`, `undoAll`.

**Run** (`scenarios.test.ts:31-38`):

1. `new GraphModel(project, { ids: sequentialIds() })`. `sequentialIds` (`R/packages/core/src/graph/ids.ts`) yields `id1`, `id2`... in call order, so scenario args refer to ids by their allocation order (for example `ungroup-restores-nodes.json` ungroups `id6` and expects `id11`). The Rust port must allocate ids in exactly the same count and order per command, or these scenarios break. Ids referenced in the scenario files: `"id1"` appears 29 times, `"id2"` 8, `"id6"` 2.
2. `start = getProjectJson()`.
3. For each command in order: `model.apply({kind, args})` and record `jsonOf(result)` (`undefined` becomes `null`).
4. `saved = parseProject(getProjectJson())` must be ok (every scenario ends in a valid saved project).
5. `observe(model, expect, {start, results})` is compared with `toEqual` against the expectation after `normalise` (sorts `links`).

**Command vocabulary**: 37 distinct kinds across 42 scenarios, with counts: `connect` 12, `recordHistory` 6, `deleteNodes` 3, `addHandle` 3, `groupSelection` 3, `createRepeatZone` 2, `addZoneItem` 2, `renameCustomSocket` 2, then one each of: `addCustomSocket`, `setCustomSocketType`, `deepClone`, `dissolveNodes`, `duplicateNodes`, `frameNodes`, `removeFromFrame`, `setHandleType`, `removeHandle`, `setHandleDefault`, `enterGroup`, `exitGroup`, `setIndexSwitchCases`, `createZone`, `pasteNodes`, `previewNode`, `rerouteEdges`, `resetNodes`, `setNodeType`, `createSimulationZone`, `setVariableType`, `removeTypeVariable`, `setNodeLabel`, `ungroupSelection`, `setVariantsBy`, `connectNewZoneItem`, `setZoneItemType`, `removeZoneItem`, `setZoneMaxIterations`.

- Every `kind` must be in `COMMANDS` (`R/packages/core/src/graph/commands.ts`, 99 names; `CommandSchema` at `scenario.ts:32` is `picklist(COMMANDS)`).
- `recordHistory` is the editor's debounced step. Commands do not record history themselves; scenarios that test undo list `recordHistory` explicitly.
- `undo` is not in scenario command lists. The harness calls it itself through `undoAll` (`scenario.ts:241-249`), see below.

**Expectation keys and how each is checked** (`ExpectSchema`, `scenario.ts:67-78`; present in 18, 34, 7, 2, 2 scenarios respectively):

- `results`: array, one per command, compared as JSON against the command's return value (`scenario.ts:114`). The return shapes are therefore part of the contract: for example `addZoneItem` returns `{id, label, type}` (`zone-items-add-retype-remove.json`).
- `documents`: keyed by a node-id path joined with `/`; `""` is the root (`scenario.ts:117-119`, `documentAt(path)`). Each document expectation can list:
    - `nodes`: id to node type, exact set (`observeDocument`, `scenario.ts:156`).
    - `links`: `"<src>.<srcHandle> -> <tgt>.<tgtHandle>"` strings, exact set, sorted (`linkLabel`, `scenario.ts:38-40`).
    - `invalidLinks`: label to reason substring. Checked against `zoneAnalysis(doc).invalidEdges` and `zones.reasons`, and `unavailableLinks(doc, path)` (`scenario.ts:192-209`). The expected text is echoed back when it is a substring of the actual reason, so mismatches show the real text. Two scenarios use this; one of the expected reasons is "can't repeat whole passes".
    - `types`: `"in:<handle>"` or `"out:<handle>"` to a type, via `resolveInputType` and `resolveOutputHandleType` (`scenario.ts:211-222`). `"no node"` if the node is missing.
    - `data`: node id to a subset of `node.data`, projected recursively (`project`, `scenario.ts:255-271`): only keys the expectation names are compared; arrays are projected element-wise.
- `groups`: definition ref to a projection of `{inputs, outputs, defaults, typeVariables}` from `project.definitions` (`scenario.ts:122-137`).
- `codegen`: `"ok"` or `{refused: substring}`: runs `generateRenderPlan(model, {uniformScopes: editableScopes(project)})` (`scenario.ts:224-238`). Two scenarios.
- `history.undoAll: "start"`: calls `apply({kind:"undo"})` until `history.canUndo` is false, then requires `getProjectJson()` to equal the starting JSON (`scenario.ts:241-249`).

Error messages are compared by substring only, so the Rust messages must contain the expected text, not match it exactly.

### A.4 GPU scenes (`fixtures/gpu`), GPU side (noted only)

Runners: `R/packages/runtime/src/gpu-tests/fixtures.ts` (`measureGpuFixture`, L41), `harness.ts` (`TestGpu`), page at `R/apps/web/src/routes/gpu-tests/+page.svelte` (globs at L21-33, rows built L51-101), and the generators `R/packages/runtime/scripts/{gpu-fixtures,feature-fixtures}.ts`.

Per fixture: build `GraphModel(project)`, `generateRenderPlan`, compile for `expect.format` (rgba16float or rgba32float, default rgba32float), then draw every `frames[i]` in order with one compiled plan and one simulation state (`fixtures.ts:64-79`). Each frame is `{time, delta, frame}`; defaults to one frame at `{time: 0, delta: 1/60, frame: 0}`. Checks read the last frame unless `frame` is set.

Check kinds (`CheckSchema`, `format.ts:111`):

- `pixels`: named pixels `{x, y, rgba: [r,g,b,a]}`, each component may be `null` (not compared), compared with `compare()` (`fixtures.ts:131-151`): NaN must equal NaN, `-0` pinned, abs-AND-rel tolerance.
- `cpu`: over a region with `stride`, `channels`, `tolerance`, `maxOff`. The CPU reference is computed per pixel through `evaluate` in a worker pool (`cpu-reference.ts:62-77`, `cpu-reference.worker.ts:14-30`: UV = `((x+0.5)/w, 1-(y+0.5)/h)`, the output node's `color` input, `canvasColor`). Off-share above `maxOff` fails. Image assets are rejected for cpu checks (`fixtures.ts:54-56`).
- `flow`: the drawn red and green as a per-frame UV motion, against a `Motion` (`translate`, `zoom`, `rotate`, `disc`, `format.ts:81-94`, evaluated at pixel centres in `fixtures.ts:254-267`). Error is `hypot(r*w - dx, -g*h - dy)`, over pixels inside `margin`; fails on mean over `maxMean` or share over one pixel over `maxOff`.

Assets: each `project.assets[i].file` must have a matching file under the fixture folder (`fixtures.ts:58-61`). 4 folders ship PNGs in `assets/images/` (`flow-*`, `flow-time-1080p`). `video-frames` uses a video asset.

Timing: `timed: true` adds `frameTime` (40 frames, best of 3 runs, `harness.ts:233-260`). Never fails on time.

GPU-side facts for the Rust runner (not CPU obligations): wgpu headless must support the target formats `rgba16float` and `rgba32float` for readback, a validation error scope around each draw (`harness.ts:187-222`), and the same 8-bit and f16 readback decode (`halfToNumber`, `harness.ts:71-78`).

### A.5 What a Rust harness must implement

CPU-side, in order of cost:

1. Project loading with the schema rules listed in `R/fixtures/schema/README.md`, serde mapping as described there.
2. Model: `new(project, ids = sequential "id<n>")`, `apply(command)` for 37 scenario kinds (99 in `COMMANDS` overall), `recordHistory`, `undo`, `canUndo`, `getProjectJson`, `parseProject`.
3. Observers: `documentAt(path)`, `nodes`, `edges`/`links`, `resolveInputType`, `resolveOutputHandleType`, `resolveNode`, `zoneAnalysis(doc)` with `invalidEdges`, `reasons`, `unavailableLinks(doc, path)`, `project.definitions` with inputs/outputs/defaults/typeVariables as JSON, `nodesById`.
4. Codegen as a pass/refuse: `generateRenderPlan` with `uniformScopes`, and `editableScopes`. Refusal message text must contain the expected substring.
5. The CPU evaluator (`testing/evaluate.ts`, 857 lines, `evaluate` L168, `evaluationContext` L66): every node type that has a case table, the standard library (through its groups), f32/i32/u32/bool/vec semantics, and the frame clock for `time`/`delta` only in GPU fixtures.
6. Node-table driver: table to project (`testing/graph.ts`, `rootProject`, `libraryHandle`, `libraryEntry`), sweep builder (`node-graphs.ts` `sweepDeclare`), and exact or tolerance comparison with NaN and `-0` rules.
7. JSON number encoding and the `null`-for-undefined result convention.

The gpui crate already has a partial CPU evaluator (`G/crates/shader-graph/src/evaluate.rs`, 366 lines, `evaluate()` at L83) and a headless wgpu `runtime::Renderer` used by `G/crates/shader-graph/tests/gpu_color.rs`. Neither has the scenario observer or the table driver.

---

## B. Rust tests in `G/crates/shader-graph`

Counts are `#[test]` per file (387 total across `src/tests/*.rs`, `tests/gpu_color.rs`, `src/color/tests.rs`, `src/nodes/color_ramp/tests.rs`). Note `R` has no `crates/`; the Rust code is in the gpui repo, as the task's path implies.

Keep as Rust unit tests (internal logic that no fixture can see):

- `frame_values.rs` (25): what is per-pixel vs per-frame, hoisting, uniform vs literal folding. These test the analysis, and `R/fixtures/gpu` only checks the pixels that result. The `video_*` and `every_video_node_gets_a_texture...` ones are cheap and specific.
- `validate.rs` (20): the project validator. No fixture kind exists for "must be rejected", so these are the only checks of rejection. Consider a small `invalid/` fixture kind later; until then keep.
- `codegen.rs` `an_empty_graph_generates_valid_wgsl`, `every_library_group_generates_valid_wgsl` (`library.rs`) and `nodes.rs` `every_node_generates_valid_wgsl_for_every_input_type`: cheap naga checks over every node, complementing the table driver. Keep the three; the rest of `codegen.rs` checks code text.
- `cpu.rs` (10): f32 rounding, integer wrap, round-half-even, saturating float-to-int, NaN to zero, division by zero. These are exactly the semantics the node tables pin (`to-int.json` already has trunc/floor cases with `-0`; `round`, `div`, `bitwise` tables cover the rest). Keep only the ones the tables lack, e.g. `f32_results_round_as_the_gpu_does` and `integer_arithmetic_wraps_both_ways`; convert the rest into table `cases`.
- `color/tests.rs` (243 lines): colour-space math round trips. Pure functions, no equivalent table. Keep.
- `color_ramp/tests.rs` (202 lines): ramp stop parsing and interpolation. Keep unless the table `color-ramp.json` covers all of it.
- `textures.rs` `thirty_two_bit_floats_are_filtered_by_hand`, `integers_are_read_at_the_nearest_texel`: CPU sampler details. Keep; the GPU fixtures cover the same on the GPU.
- `layout.rs` (6): only if the Rust layout module survives; they test an algorithm no fixture pins.

Duplicates of scenarios or GPU/node fixtures (drop after the fixture exists, or after the port reaches it):

- Frames: `frames.rs` (8) against `frame-holds-and-releases-nodes`, `delete-frame-keeps-its-nodes`, `ungroup-restores-nodes`, `group...` scenarios.
- Groups and interface: `groups.rs` (9) against `group-selection-builds-interface`, `deep-clone-locked-library-group`, `group-output-one-link-at-a-time`, `group-handle-*` (4), `group-enum-owner-variant`. `boundaries.rs` (9) against `group-output-one-link-at-a-time` and `type-owned-input-link-kept`.
- Type variables: `type_variables.rs` (15) against `type-variable-*` (5), `variants-follow-type-variable`, `generic-node-takes-link-type`, `zone-items-*`. Keep `one_function_is_emitted_per_combination_of_types` only as a codegen check.
- Enums: `enums.rs` (29) against `group-enum-owner-variant`, `variants-follow-type-variable`, `index-switch-cases-drop-links`. The `match_*` and `width_switch_*` tests belong to node tables (`match.json` is skipped: its cases need the enum; `index-switch.json`, `width-switch.json` exist).
- Editing: `model.rs` (13), `model_edits.rs` (9), `edits.rs` (3), `reroute.rs` (4), `preview.rs` (5) against `connect-*`, `connect-refuses-cycle`, `paste-keeps-inner-links`, `duplicate-keeps-inner-links`, `dissolve-chain-links-around`, `reset-restores-default-values`, `delete-nodes-removes-links`, `undo-connections-and-deletes`, `reroute-*`, `preview-node-replaces-link`.
- Zones and passes: `passes.rs` (26) and parts of `frame_values.rs` against `repeat-zone-created`, `passes-zone-*`, `zone-*` (7), `simulation-zone-created`, `feature-*` GPU folders. Keep the classification part (what can be a pass), drop the pixel results.
- Custom WGSL: `custom.rs` (11) against `custom-socket-*` (4), `custom-socket-names-must-be-identifiers`, `custom-socket-retype-drops-link`. Keep the WGSL validation and the name rules, which are also in `validate.rs`.
- Textures and formats: `textures.rs` (10) partly against `feature-format-*` (about 14 GPU folders), `feature-sample-*` (4), `texture-size-of-another`, `load-texel-*`. Drop the pixel-result tests.
- Library: `library.rs` (12): `the_library_loads`, `an_unknown_library_version_*`, `an_exact_stored_older_version_*` are data-contract tests (keep); the rest duplicate the 136 node tables.
- `assets.rs` (6): round trips and video pick. Keep the round trip, drop the rest against `video-frames`.
- `settings.rs` (4), `types.rs` (5), `index_switch.rs` (4), `layout.rs`: small; fold into scenarios or keep as they are.
- `tests/gpu_color.rs` (3): GPU colour groups against CPU conversions. Duplicates the `std-oklab-*`, `std-linear-rgb-*`, `std-oklch-*` tables (sweeps), so drop once those are ported.

Helpers: `testing.rs` (`TestGraph`, `set`, `link`, `eval`, `program`) and `src/tests/builders.rs` (no tests). They build graphs in Rust, the counterpart of `graph()` in `harness.ts`. They can go once scenarios drive the same code.

---

## C. `$core` API surface

### C.1 How the frontends hold the model

- `R/packages/editor/src/lib/graph-manager.svelte.ts:41`: `class GraphManager extends GraphModel`, with `$state` created in `createState()` (L48). Components obtain it with `getGraphManager()` (`graph-manager.svelte.ts`, exported via `R/packages/editor/src/lib/index.ts:6`). 37 files use the local name `graph`; `R/packages/editor/src/lib/graph-view.svelte.ts` holds it as `this.graph`.
- `R/packages/runtime`: non-test code never constructs a `GraphModel`. The only constructions are in `gpu-tests/harness.ts:54`, `gpu-tests/fixtures.ts:64`, and `gpu-tests/cpu-reference.worker.ts:21`. The runtime consumes `$core` values: plan types (`RenderPlan`, `PassDecl`, `ResourceDecl`, `FrameProgram`, `UniformValue`, `LoopDecl`), `planPasses`, `frameDependencies`, `evaluateFrame`, `mipLevelCount`, `mipWeights`, `resolveSize`, `videoTime`, field constants, `wgslMat3`.
- `R/apps/web`: `+page.svelte` reads `graph.activeDocument`, `graph.hasUnsavedChanges()`, and `graph.selectedNodeIds`; `stdlib-layout.ts:19` posts `graph.getProjectJson()`.

### C.2 Symbol table (`$core` and `$core/testing`)

Files: editor 66 total across all three trees for `$core`; 219 distinct names. "Sites" is the number of textual occurrences outside import statements across `packages/editor/src`, `packages/runtime/src` and `apps/web/src` (test files included, so it over-counts slightly; `RenderPlan`-style type names may also match local shadows). `T` = type-only import; `V` = value. Pkg counts are `editor/runtime/web` files.

| Symbol                 | Kind | Files (ed/rt/web) | Sites                | Module        |
| ---------------------- | ---- | ----------------- | -------------------- | ------------- |
| RenderPlan             | T    | 8 (2/6/0)         | 20                   | $core         |
| ColorSpace             | T    | 11 (2/9/0)        | 16                   | $core         |
| GroupHandleDef         | T    | 2 (2/0/0)         | 16                   | $core         |
| SocketType             | T    | 4 (4/0/0)         | 16                   | $core         |
| readComponent          | V    | 6 (6/0/0)         | 15                   | $core         |
| Asset                  | T    | 4 (3/1/0)         | 12                   | $core         |
| GraphNode              | T    | 5 (5/0/0)         | 11                   | $core         |
| NodeGeometry           | T    | 5 (5/0/0)         | 11                   | $core         |
| HydratedGraphDocument  | T    | 7 (7/0/0)         | 10                   | $core         |
| AddMenuEntry           | T    | 2 (2/0/0)         | 10                   | $core         |
| WgslType               | T    | 6 (6/0/0)         | 10                   | $core         |
| Rect                   | T    | 1 (1/0/0)         | 10                   | $core         |
| Box                    | T    | 2 (2/0/0)         | 9                    | $core         |
| ShaderProgram          | T    | 3 (0/3/0)         | 9                    | $core         |
| mipWeights             | V    | 1 (0/1/0)         | 9                    | $core         |
| NodeData               | T    | 8 (7/1/0)         | 8                    | $core         |
| FrameValues            | T    | 3 (0/3/0)         | 8                    | $core         |
| mipLevelCount          | V    | 2 (0/2/0)         | 8                    | $core         |
| TextureFormat          | T    | 3 (0/3/0)         | 8                    | $core         |
| InputValue             | T    | 6 (6/0/0)         | 7                    | $core         |
| GraphProject           | T    | 5 (1/3/1)         | 7                    | $core         |
| GraphEdge              | T    | 2 (2/0/0)         | 6                    | $core         |
| GraphModel             | V    | 4 (1/3/0)         | 6                    | $core         |
| isTexture              | V    | 3 (3/0/0)         | 6                    | $core         |
| SOCKET_TYPES           | V    | 3 (3/0/0)         | 6                    | $core         |
| GroupSide              | T    | 1 (1/0/0)         | 6                    | $core         |
| findArea               | V    | 1 (1/0/0)         | 6                    | $core         |
| TextureSource          | T    | 1 (0/1/0)         | 6                    | $core         |
| TypeVariable           | T    | 2 (2/0/0)         | 5                    | $core         |
| typeComponents         | V    | 2 (2/0/0)         | 5                    | $core         |
| typeKind               | V    | 3 (3/0/0)         | 5                    | $core         |
| ColorComponents        | T    | 2 (2/0/0)         | 5                    | $core         |
| enumValue              | V    | 3 (3/0/0)         | 5                    | $core         |
| Rgba                   | T    | 2 (2/0/0)         | 5                    | $core         |
| PassDecl               | T    | 2 (0/2/0)         | 5                    | $core         |
| ResourceDecl           | T    | 3 (0/3/0)         | 5                    | $core         |
| FrameProgram           | T    | 4 (0/4/0)         | 5                    | $core         |
| Viewport               | T    | 2 (2/0/0)         | 4                    | $core         |
| err                    | V    | 1 (1/0/0)         | 4                    | $core         |
| socketKind             | V    | 1 (1/0/0)         | 4                    | $core         |
| WGSL_TYPES             | V    | 4 (4/0/0)         | 4                    | $core         |
| EnumVariant            | T    | 2 (2/0/0)         | 4                    | $core         |
| InputOwner             | T    | 1 (1/0/0)         | 4                    | $core         |
| planPasses             | V    | 2 (1/1/0)         | 4                    | $core         |
| TEXTURE_FORMATS        | V    | 2 (2/0/0)         | 4                    | $core         |
| areaAt                 | V    | 1 (1/0/0)         | 4                    | $core         |
| FrameAnalysis          | T    | 1 (1/0/0)         | 4                    | $core         |
| UniformValue           | T    | 3 (0/3/0)         | 4                    | $core         |
| PLAN_TARGET            | V    | 3 (0/3/0)         | 4                    | $core         |
| BUNDLE_EXTENSIONS      | V    | 2 (1/0/1)         | 3                    | $core         |
| NodeSetting            | T    | 1 (1/0/0)         | 3                    | $core         |
| settingValue           | V    | 1 (1/0/0)         | 3                    | $core         |
| TYPE_SETS              | V    | 2 (2/0/0)         | 3                    | $core         |
| InputControl           | T    | 2 (2/0/0)         | 3                    | $core         |
| EditorType             | T    | 3 (3/0/0)         | 3                    | $core         |
| PendingConnection      | T    | 1 (1/0/0)         | 3                    | $core         |
| MAX_FPS                | V    | 2 (2/0/0)         | 3                    | $core         |
| Area                   | T    | 1 (1/0/0)         | 3                    | $core         |
| edgeAt                 | V    | 1 (1/0/0)         | 3                    | $core         |
| Screen                 | T    | 1 (1/0/0)         | 3                    | $core         |
| splitArea              | V    | 1 (1/0/0)         | 3                    | $core         |
| Check                  | T    | 1 (0/1/0)         | 3                    | $core/testing |
| Value                  | T    | 1 (0/1/0)         | 3                    | $core         |
| evaluate               | V    | 1 (0/1/0)         | 3                    | $core/testing |
| Bundle                 | T    | 1 (1/0/0)         | 2                    | $core         |
| BundleKind             | T    | 1 (1/0/0)         | 2                    | $core         |
| GraphModelState        | T    | 1 (1/0/0)         | 2                    | $core         |
| verifiedFiles          | V    | 1 (1/0/0)         | 2                    | $core         |
| HandleType             | T    | 2 (2/0/0)         | 2                    | $core         |
| inputControl           | V    | 2 (2/0/0)         | 2                    | $core         |
| isZoneNodeType         | V    | 2 (2/0/0)         | 2                    | $core         |
| keepsTextures          | V    | 2 (2/0/0)         | 2                    | $core         |
| NEW_ITEM_HANDLE        | V    | 1 (1/0/0)         | 2                    | $core         |
| MenuSection            | T    | 1 (1/0/0)         | 2                    | $core         |
| searchEntries          | V    | 1 (1/0/0)         | 2                    | $core         |
| typeSetOf              | V    | 2 (2/0/0)         | 2                    | $core         |
| withDefaultType        | V    | 1 (1/0/0)         | 2                    | $core         |
| LAYOUT_FRAME           | V    | 2 (2/0/0)         | 2                    | $core         |
| boundType              | V    | 1 (1/0/0)         | 2                    | $core         |
| FLOAT_TYPES            | V    | 1 (1/0/0)         | 2                    | $core         |
| offeredFor             | V    | 1 (1/0/0)         | 2                    | $core         |
| generateRenderPlan     | V    | 2 (1/1/0)         | 2                    | $core         |
| reachableShaderHash    | V    | 1 (1/0/0)         | 2                    | $core         |
| ZoneItem               | T    | 1 (1/0/0)         | 2                    | $core         |
| hidesLinks             | V    | 1 (1/0/0)         | 2                    | $core         |
| ScalarKind             | T    | 1 (1/0/0)         | 2                    | $core         |
| MAX_CANVAS_SIZE        | V    | 1 (1/0/0)         | 2                    | $core         |
| ProjectSettings        | T    | 2 (2/0/0)         | 2                    | $core         |
| COLOR_SPACES           | V    | 1 (1/0/0)         | 2                    | $core         |
| componentKeys          | V    | 2 (2/0/0)         | 2                    | $core         |
| withComponent          | V    | 2 (2/0/0)         | 2                    | $core         |
| DockTarget             | T    | 1 (1/0/0)         | 2                    | $core         |
| joinAreas              | V    | 1 (1/0/0)         | 2                    | $core         |
| MinSize                | T    | 1 (1/0/0)         | 2                    | $core         |
| swapAreas              | V    | 1 (1/0/0)         | 2                    | $core         |
| SocketSide             | T    | 1 (1/0/0)         | 2                    | $core         |
| VIDEO_ENDS             | V    | 1 (1/0/0)         | 2                    | $core         |
| renderItemFormat       | V    | 1 (1/0/0)         | 2                    | $core         |
| CurvePoint             | T    | 1 (1/0/0)         | 2                    | $core         |
| TextureSize            | T    | 2 (0/2/0)         | 2                    | $core         |
| FrameDependencies      | T    | 1 (0/1/0)         | 2                    | $core         |
| FrameRef               | T    | 2 (0/2/0)         | 2                    | $core         |
| evaluateFrame          | V    | 2 (0/2/0)         | 2                    | $core         |
| FrameEnv               | T    | 2 (0/2/0)         | 2                    | $core         |
| SamplerAddress         | T    | 1 (0/1/0)         | 2                    | $core         |
| buildProgram           | V    | 1 (0/1/0)         | 2                    | $core         |
| VideoPlayback          | T    | 1 (0/1/0)         | 2                    | $core         |
| LoopDecl               | T    | 1 (0/1/0)         | 2                    | $core         |
| FixtureFrame           | T    | 2 (0/2/0)         | 2                    | $core/testing |
| GpuFixture             | T    | 1 (0/1/0)         | 2                    | $core/testing |
| GpuFixtureSchema       | V    | 1 (0/1/0)         | 2                    | $core/testing |
| planKey                | V    | 1 (1/0/0)         | 1                    | $core         |
| assetFile              | V    | 1 (1/0/0)         | 1                    | $core         |
| assetHash              | V    | 1 (1/0/0)         | 1                    | $core         |
| assetKindOf            | V    | 1 (1/0/0)         | 1                    | $core         |
| assetName              | V    | 1 (1/0/0)         | 1                    | $core         |
| defaultScene           | V    | 1 (1/0/0)         | 1                    | $core         |
| defaultScreen          | V    | 1 (1/0/0)         | 1                    | $core         |
| defaultSettings        | V    | 1 (1/0/0)         | 1                    | $core         |
| describeLoadError      | V    | 1 (1/0/0)         | 1                    | $core         |
| GroupsFile             | T    | 1 (1/0/0)         | 1                    | $core         |
| HistoryCounts          | T    | 1 (1/0/0)         | 1                    | $core         |
| IdSource               | T    | 1 (1/0/0)         | 1                    | $core         |
| LoadError              | T    | 1 (1/0/0)         | 1                    | $core         |
| LoadResult             | T    | 1 (1/0/0)         | 1                    | $core         |
| MAX_BUNDLE_BYTES       | V    | 1 (1/0/0)         | 1                    | $core         |
| NodeClipboard          | T    | 1 (1/0/0)         | 1                    | $core         |
| packBundle             | V    | 1 (1/0/0)         | 1                    | $core         |
| parseGroups            | V    | 1 (1/0/0)         | 1                    | $core         |
| unpackBundle           | V    | 1 (1/0/0)         | 1                    | $core         |
| interfaceOf            | V    | 1 (1/0/0)         | 1                    | $core         |
| sideOf                 | V    | 1 (1/0/0)         | 1                    | $core         |
| zoneItems              | V    | 1 (1/0/0)         | 1                    | $core         |
| zoneKindOf             | V    | 1 (1/0/0)         | 1                    | $core         |
| groupByHeading         | V    | 1 (1/0/0)         | 1                    | $core         |
| groupResults           | V    | 1 (1/0/0)         | 1                    | $core         |
| highlightParts         | V    | 1 (1/0/0)         | 1                    | $core         |
| SearchResult           | T    | 1 (1/0/0)         | 1                    | $core         |
| canCompile             | V    | 1 (1/0/0)         | 1                    | $core         |
| COLOR_DISPLAYS         | V    | 1 (1/0/0)         | 1                    | $core         |
| ColorDisplay           | T    | 1 (1/0/0)         | 1                    | $core         |
| groupInputDef          | V    | 1 (1/0/0)         | 1                    | $core         |
| nextVariantValue       | V    | 1 (1/0/0)         | 1                    | $core         |
| ownerExists            | V    | 1 (1/0/0)         | 1                    | $core         |
| TOGGLE_VARIANTS        | V    | 1 (1/0/0)         | 1                    | $core         |
| valueType              | V    | 1 (1/0/0)         | 1                    | $core         |
| variantTypes           | V    | 1 (1/0/0)         | 1                    | $core         |
| EDITOR_TYPES           | V    | 1 (1/0/0)         | 1                    | $core         |
| addMenuEntries         | V    | 1 (1/0/0)         | 1                    | $core         |
| HydratedGraphProject   | T    | 1 (1/0/0)         | 1                    | $core         |
| editableScopes         | V    | 1 (1/0/0)         | 1                    | $core         |
| planUniformInputs      | V    | 1 (1/0/0)         | 1                    | $core         |
| planUniforms           | V    | 1 (1/0/0)         | 1                    | $core         |
| DEFAULT_MAX_ITERATIONS | V    | 1 (1/0/0)         | 1                    | $core         |
| isInferredItem         | V    | 1 (1/0/0)         | 1                    | $core         |
| MAX_PASS_ITERATIONS    | V    | 1 (1/0/0)         | 1                    | $core         |
| zoneMaxIterations      | V    | 1 (1/0/0)         | 1                    | $core         |
| FRAME_TINTS            | V    | 1 (1/0/0)         | 1                    | $core         |
| FrameTint              | T    | 1 (1/0/0)         | 1                    | $core         |
| DYNAMIC_NODE_TYPES     | V    | 1 (1/0/0)         | 0 (imported, unused) | $core         |
| nodeRegistry           | V    | 1 (1/0/0)         | 1                    | $core         |
| SCALAR_KINDS           | V    | 1 (1/0/0)         | 1                    | $core         |
| closeArea              | V    | 1 (1/0/0)         | 1                    | $core         |
| defaultEditor          | V    | 1 (1/0/0)         | 1                    | $core         |
| dockArea               | V    | 1 (1/0/0)         | 1                    | $core         |
| EdgeSelection          | T    | 1 (1/0/0)         | 1                    | $core         |
| moveEdge               | V    | 1 (1/0/0)         | 1                    | $core         |
| neighbourSide          | V    | 1 (1/0/0)         | 1                    | $core         |
| colorRampStops         | V    | 1 (1/0/0)         | 1                    | $core         |
| RAMP_HUE               | V    | 1 (1/0/0)         | 1                    | $core         |
| RAMP_HUES              | V    | 1 (1/0/0)         | 1                    | $core         |
| RAMP_INTERPOLATION     | V    | 1 (1/0/0)         | 1                    | $core         |
| RAMP_INTERPOLATIONS    | V    | 1 (1/0/0)         | 1                    | $core         |
| RAMP_SPACE             | V    | 1 (1/0/0)         | 1                    | $core         |
| RAMP_SPACES            | V    | 1 (1/0/0)         | 1                    | $core         |
| RampModes              | T    | 1 (1/0/0)         | 1                    | $core         |
| RampStop               | T    | 1 (1/0/0)         | 1                    | $core         |
| CustomSockets          | T    | 1 (1/0/0)         | 1                    | $core         |
| AssetKind              | T    | 1 (1/0/0)         | 1                    | $core         |
| DEFAULT_PLAYBACK       | V    | 1 (1/0/0)         | 1                    | $core         |
| VideoEnd               | T    | 1 (1/0/0)         | 1                    | $core         |
| ColorMode              | T    | 1 (1/0/0)         | 1                    | $core         |
| NodeColorWidget        | T    | 1 (1/0/0)         | 1                    | $core         |
| NodeInputDef           | T    | 1 (1/0/0)         | 1                    | $core         |
| mipsProblem            | V    | 1 (1/0/0)         | 1                    | $core         |
| renderItemType         | V    | 1 (1/0/0)         | 1                    | $core         |
| customSockets          | V    | 1 (1/0/0)         | 1                    | $core         |
| LINEAR_CURVE           | V    | 1 (1/0/0)         | 1                    | $core         |
| indexSwitchCases       | V    | 1 (1/0/0)         | 1                    | $core         |
| analyzeFrames          | V    | 1 (1/0/0)         | 1                    | $core         |
| estimateFrameHeader    | V    | 1 (1/0/0)         | 1                    | $core         |
| frameRects             | V    | 1 (1/0/0)         | 1                    | $core         |
| unionOf                | V    | 1 (1/0/0)         | 1                    | $core         |
| ZoneAnalysis           | T    | 1 (1/0/0)         | 1                    | $core         |
| Zone                   | T    | 1 (1/0/0)         | 1                    | $core         |
| DISPLAY_P3_FIELD       | V    | 1 (0/1/0)         | 1                    | $core         |
| SIMULATION_DELTA_FIELD | V    | 1 (0/1/0)         | 1                    | $core         |
| UniformBlock           | T    | 1 (0/1/0)         | 1                    | $core         |
| frameDependencies      | V    | 1 (0/1/0)         | 1                    | $core         |
| SRGB_TO_DISPLAY_P3     | V    | 1 (0/1/0)         | 1                    | $core         |
| wgslMat3               | V    | 1 (0/1/0)         | 1                    | $core         |
| SamplerFilter          | T    | 1 (0/1/0)         | 1                    | $core         |
| videoTime              | V    | 1 (0/1/0)         | 1                    | $core         |
| FrameArg               | T    | 1 (0/1/0)         | 1                    | $core         |
| LoopItem               | T    | 1 (0/1/0)         | 1                    | $core         |
| PlanNode               | T    | 1 (0/1/0)         | 1                    | $core         |
| resolveSize            | V    | 1 (0/1/0)         | 1                    | $core         |
| StateRead              | T    | 1 (0/1/0)         | 1                    | $core         |
| exactNumber            | V    | 1 (0/1/0)         | 1                    | $core/testing |
| Motion                 | T    | 1 (0/1/0)         | 1                    | $core/testing |
| Tolerance              | T    | 1 (0/1/0)         | 1                    | $core/testing |
| evaluationContext      | V    | 1 (0/1/0)         | 1                    | $core/testing |
| GraphDocumentNode      | T    | 1 (0/1/0)         | 1                    | $core         |
| NodeType               | T    | 1 (0/1/0)         | 1                    | $core         |
| ROOT_ID                | V    | 1 (0/1/0)         | 1                    | $core         |
| standardLibrary        | V    | 1 (0/1/0)         | 1                    | $core         |
| StandardLibraryEntry   | T    | 1 (0/1/0)         | 1                    | $core         |
| nodeFixtures           | V    | 1 (0/0/1)         | 1                    | $core/testing |
| NodeTableSchema        | V    | 1 (0/0/1)         | 1                    | $core/testing |

The table above lists all 219 names with their import kind (`T` when imported as a type). Most are functions or constants; `GraphModel` is the only class imported from `$core` by the frontends.

### C.3 `GraphModel` members used by the frontends

How I counted. The editor only reaches the model through the variable `graph` (or `this.graph`). Receiver-agnostic counts (any `.name` matching a public method or property of `packages/core/src/graph/model*.ts`) agree with the `graph.X` counts below. Declarations are in `model-base.ts`, `model.ts`, `model-groups.ts`, `model-zones.ts`, `model-edits.ts`, `model-assets.ts`, `model-custom.ts`, `model-frames.ts`, `model-preview.ts`.

**Commands (mutations)**

Every edit goes through `apply(command)` (`R/packages/core/src/graph/model.ts:114`, dispatching by name with `applyCommand`). 155 call sites: `graph.apply` 148, `this.graph.apply` 7, across 28 editor files; largest: `GroupSettings.svelte` 22, `GraphContent.svelte` 21, `NodeShell.svelte` 11, `ZoneSettings.svelte` 12, `GraphMenu.svelte` 9, `SocketsEditor.svelte` 6, `ItemsWidget.svelte` 7, `AssetWidget.svelte` 5. The frontends use 90 distinct command names, all in `COMMANDS` (`commands.ts`, 99 total). The other 9 `COMMANDS` names are not called by the frontends (not traced further).

Direct mutators outside `apply`, in `GraphManager` (`graph-manager.svelte.ts`): `copy` (L89), `cut` (L95), `paste` (L102), `openSheet` (L81), `upload` (L201), `importFiles` (L230), `importGroupFiles` (L280), `exportGroup` (L271), `save` (L190), `replaceAssetFile` (L255). Two model methods are called directly from the frontends: `setDocumentNodes` (`model.ts:539`) and `setDocumentEdges` (`model.ts:547`), one site each.

Other calls that change state: `recordHistory` (through `apply`, from `Editor.svelte`'s debounced effect, `Editor.svelte:28-46`), `undo` and `redo` (through `apply`), `enterGroup`/`exitGroup` (through `apply`), `sheetNodeId` and `settingsPage` (editor-only `$state` on `GraphManager`, `graph-manager.svelte.ts:75,78`).

**State reads (documents, nodes, edges, settings, selections)**

| Member                                                                                         | Where                                                                             | Sites (`graph.X`, `this.graph.X`) | Notes                                                                                                                        |
| ---------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------- | --------------------------------- | ---------------------------------------------------------------------------------------------------------------------------- |
| `project`                                                                                      | `model-base.ts:83`                                                                | 7                                 | `project.definitions` map, editor and web; read per render in `GroupSettings`, `GraphContent`, `Editor` (`Editor.svelte:35`) |
| `screen`                                                                                       | `model-base.ts:88`                                                                | 23                                | layout; `ScreenLayout.svelte`                                                                                                |
| `settings`                                                                                     | `model-base.ts:84`                                                                | 21                                | project settings; `CanvasSettings`, `TimeSettings`                                                                           |
| `assets`                                                                                       | `model-base.ts:86`                                                                | 7                                 |                                                                                                                              |
| `selectedNodeIds`                                                                              | `model-base.ts:91`                                                                | 10 + 1 (`this.graph`) + web       | editor and web routes                                                                                                        |
| `selectedGroupRef`                                                                             | `model-groups.ts:104`                                                             | 2                                 |                                                                                                                              |
| `activeArea`, `graphArea`, `path`, `canvas`, `canvases`, `clipboard`, `history`                | `model-base.ts:90,225,260`, `graph-manager.svelte.ts:112,118,88`, `model.ts:96`   | 2+2, 3+2, 4+2, 3, 2, 1, 4         | per-area view state; `history` counts are `$state`                                                                           |
| `activeDocument`, `root`, `documentAt(path)`, `definitionRefAt(path)`, `activeDefinitionRef`   | `model-base.ts:437,448,459,303`                                                   | 4, 2, 1, 1, 1                     | documents: `ReactiveGraphDocument` (`reactive-document.svelte.ts`)                                                           |
| `resolveNode(id)`                                                                              | `model-base.ts:398`                                                               | 9                                 | per node render in `NodeSheet`, `GroupSettings`, `ZoneSettings`, `GradientEdge` (per edge)                                   |
| `resolveNodeInputs(id, path)` / `resolveNodeOutputs(id, path)`                                 | `model-base.ts`                                                                   | 1 / 2                             | `NodeShell.svelte:92,97` (chained across lines, so grep for `graph.` misses it)                                              |
| `resolveInputType`, `resolveOutputHandleType`                                                  | `model-base.ts:789,850`                                                           | 3, 2                              | types of sockets                                                                                                             |
| `resolveDescriptor(node)`                                                                      | `model-base.ts:467`                                                               | 1                                 |                                                                                                                              |
| `isLocked`, `isLockedAt(path)`                                                                 | `model-base.ts:610,602`                                                           | 9, 2                              |                                                                                                                              |
| `hiddenInputs`                                                                                 | `model-groups.ts:1050`                                                            | 2 (+ 2 receiver-agnostic)         |                                                                                                                              |
| `nodeLabel`                                                                                    | `model-edits.ts:294`                                                              | 4                                 |                                                                                                                              |
| `pathLabelsAt`, `pathLabels`                                                                   | `model-base.ts:620`                                                               | 1, 2                              | breadcrumb                                                                                                                   |
| `typeChoice`, `variableChoices`, `typeCache`                                                   | `model.ts:729`, `model-groups.ts:1422`, `model-base.ts:298`                       | 1, 1, 1                           |                                                                                                                              |
| `connectableEntries`, `entryHandleFor`, `isValidConnection`                                    | `model.ts:297,339,195`                                                            | 1 each                            | add-menu and link drag                                                                                                       |
| `isLabelAvailable`, `defaultNodeLabel`                                                         | `model-groups.ts:899`, `model-edits.ts:290`                                       | 1, 1                              |                                                                                                                              |
| `getZoneItems`, `zoneKind`, `getRenderItems`                                                   | `model-zones.ts:164,148`, `model-custom.ts:189`                                   | 1 each                            |                                                                                                                              |
| `asset`, `assetUsages`, `missingAsset`, `outdatedLibraryVersion`, `fileProblems`, `assetFiles` | `model-assets.ts:18,55,93`, `model-base.ts:775`, `graph-manager.svelte.ts:161,42` | 1, 1, 1, 1, 4, 4                  | assets                                                                                                                       |
| `hasUnsavedChanges()`, `getProjectJson()`                                                      | `model.ts:182,606`                                                                | 1 + 1 (web) and 1 + 1             | save, unsaved-changes prompt                                                                                                 |
| `getPrunableGroups`, `getProjectJson`                                                          | `model-groups.ts:955`                                                             | 1                                 |                                                                                                                              |

**Derived analyses**

| Analysis                                         | Where                                                                                         | Sites                            | Memoised on                                                           | Called from                                                                                                              |
| ------------------------------------------------ | --------------------------------------------------------------------------------------------- | -------------------------------- | --------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------ |
| `zoneAnalysis(doc)`                              | `model-base.ts:475` (`WeakMap` keyed on nodes and edges arrays, `zoneCache`)                  | 4 + `activeZones` 1              | nodes, edges, simulating/looping sets                                 | `NodeShell.svelte:163,172`, `NodeSheet.svelte:31`, `ZoneBubbles.svelte:35`, `graph-view.svelte.ts:62`, `scenario.ts:198` |
| `frameAnalysis(doc)`                             | `model-base.ts:522` (`frameCache`, memoised on `doc.nodes`)                                   | 6                                | node array and frame membership                                       | `GraphMenu.svelte:54`, `FrameBackdrops.svelte:13`, `graph-view.svelte.ts:61,94,121,157`                                  |
| `passAnalysis()`                                 | `model.ts:487` (`passCache`; keys are assets, typeCaches, every definition's nodes and edges) | 2 (`GradientEdge.svelte:65,112`) | as listed                                                             | `GradientEdge.svelte` per edge                                                                                           |
| `frameValueAnalysis()`                           | `model.ts:514` (`frameValueCache`, on `passAnalysis()`)                                       | 1 (`GradientEdge.svelte:80`)     |                                                                       |                                                                                                                          |
| `unavailableLinks(doc, path)`                    | `model-base.ts:911`                                                                           | 1                                |                                                                       | `graph-view.svelte.ts:68`                                                                                                |
| `isEdgeInvalid(id)`, `zoneLinkReason(id)`        | `model-zones.ts:43,48`                                                                        | 1 each                           | zone analysis                                                         | `GradientEdge.svelte:91,98`                                                                                              |
| `generateRenderPlan(graph, {uniformScopes})`     | `codegen/plan.ts:235`                                                                         | 1 (`Editor.svelte:84`)           | no memo; the editor reruns it only when `reachableShaderHash` changes | takes the model itself, see C.4                                                                                          |
| `planUniforms(plan, graph)`                      | `codegen/plan.ts:528`                                                                         | 1 (`Editor.svelte:79`)           |                                                                       | takes `Pick<CodegenGraph,'resolveNode'>`                                                                                 |
| `reachableShaderHash(project, assets, ignored?)` | `codegen/generate.ts:342`                                                                     | 2 (`Editor.svelte:70,74`)        |                                                                       | runs on every `graph.project` change (see C.5)                                                                           |

**Static data (library, registries, catalogs)**

`standardLibrary` (`R/packages/core/src/library`, used by `runtime/gpu-tests/harness.ts:59`, one site), `nodeRegistry` (`editor`, one), `NODE_TYPES`/`registeredNodes` (tests only), `DYNAMIC_NODE_TYPES` (imported, never used), `BUNDLE_EXTENSIONS` and `MAX_BUNDLE_BYTES`, `WGSL_TYPES`, `SOCKET_TYPES`, `TEXTURE_FORMATS`, `COLOR_SPACES`, `EDITOR_TYPES`, `TYPE_SETS`, `FRAME_TINTS`, `RAMP_*`, `defaultScene`, `defaultScreen`, `defaultSettings`, `LINEAR_CURVE`, `DEFAULT_PLAYBACK`, `VIDEO_ENDS`, `MAX_FPS`, `MAX_CANVAS_SIZE`. Read once per session or per menu open, so they are cheap to copy or to receive as JSON.

### C.4 Large returns across a WASM boundary

- `project` (a whole `GraphProject` with every definition) is read directly by `Editor.svelte:35,67,70,74`, `GroupSettings.svelte:54`, `GraphContent.svelte:75,130`. Every shader-relevant change reads it. A WASM design needs an immutable snapshot or per-document patches here, not a copy per read.
- `documentAt(path)` / `activeDocument` / `root` return a whole hydrated document (nodes, edges, indexes such as `nodesById` and `edgesByTarget`). The editor reads `graph.activeDocument.nodes` in `NodeSheet.svelte:16`, `GraphContent`, and `+page.svelte:71`. Only small projections are needed in most places.
- `zoneAnalysis`, `frameAnalysis`, `passAnalysis`, `frameValueAnalysis`, `unavailableLinks`: each returns a structure with maps over every node or edge of the document (zones, frames, invalid edges, reasons, texture passes). Memoised on the model, so they cross once per edit that changes structure. A moved node keeps them (`frameCache` keys on membership, not geometry).
- `getProjectJson()` serialises the whole project, and the history step records a full `contentSnapshot()`. `recordHistory` is called from the debounced effect (`Editor.svelte:42`, 300 ms after the last change), not per frame, but `apply({kind:"undo"})` and `undoAll` run it per step.
- `generateRenderPlan`: returns the full render plan (passes, uniform inputs, resources) with the shader source. The runtime then compiles it. Called from `Editor.svelte:84` only when the shader hash changes.
- `reachableShaderHash` walks every reachable node and edge plus group definitions and returns a string. It is the one analysis called per edit (see C.5).
- `evaluate` (CPU) and `evaluationContext` are test-only in the frontends; the CPU reference worker calls `evaluate` once per pixel (`cpu-reference.worker.ts:24-33`), which is the per-pixel call pattern a WASM port must keep inside one module.

### C.5 Per frame and per edit call sites

Per edit (structural or value change):

- `Editor.svelte:28-46`: history effect. Tracks every definition's `nodes`, `edges`, labels, and types, so any node move or value drag re-runs it and schedules `recordHistory`. Debounced to 300 ms.
- `Editor.svelte:66-75`: shader effect. Tracks `graph.project` (through `uniformScopes`) and calls `reachableShaderHash(graph.project, graph.assets)` on every change, including node moves. If the hash matches the last one, nothing else runs; otherwise `planUniforms` (`Editor.svelte:79`) or `generateRenderPlan` (`Editor.svelte:84`). This is the largest per-edit cost crossing into `$core`, and it reads the entire project on every drag. Worth measuring in the baseline task.
- `GradientEdge.svelte:65-112`: `passAnalysis()`, `frameValueAnalysis().link(...)`, `renders().size` per link render, which is per link per change.
- `NodeShell.svelte:92-172`: `resolveNodeInputs`, `resolveNodeOutputs`, `zoneAnalysis` per node render.
- `graph-view.svelte.ts:54-68`: `documentAt`, `frameAnalysis`, `zoneAnalysis`, `unavailableLinks` as `$derived`, so each area recomputes on its document change.

Per frame (render loop, not per edit):

- `R/packages/runtime/src/renderer.ts:202` and `plan-walk.ts` (imports `evaluateFrame`) for the frame values of the current clock (per drawn frame). Pure data in, data out; needs no model.
- `renderer.ts:163,325,433` `planPasses(plan.passes)`: called on compile and on `update(plan)`, not per frame.
- `loops.ts:51` `frameDependencies(program, refs)`: cached in `DependencyCache`, so it runs on plan change.
- `program.ts:168-169` writes `DISPLAY_P3_FIELD` and `SIMULATION_DELTA_FIELD` into uniforms per frame: field constants only.
- `renderer.ts:220`, `mips.ts`: `mipLevelCount`, `mipWeights` on texture (re)creation, not per frame.
- Nothing in the runtime calls a `GraphModel` method per frame. The runtime never holds a model outside `gpu-tests`. Good for the boundary: the per-frame path is already data-only.

### C.6 Coupling problems to flag

1. Codegen takes the live model: `generateRenderPlan(graph: CodegenGraph)` (`codegen/plan.ts:235`), where `CodegenGraph = Pick<GraphModel, "root"|"project"|"typeResolver"|"resolveDescriptor"|"resolveNode"|"assets">` (`codegen/generate.ts:394-397`). `planUniforms` takes `{resolveNode}` (`plan.ts:529`). These are callbacks into the model, so the Rust codegen would need either the same callbacks across the boundary (chatty) or a flattened snapshot of the resolved graph.
2. `GraphManager` is a `$state`-reactive subclass of the model (`graph-manager.svelte.ts:41`), and `createState`/`createDocument` are overridden hooks. Any Rust model needs a snapshot or event API, not inheritance.
3. Scenario observers reach into `model.zoneAnalysis`, `unavailableLinks`, `resolveInputType`, `documentAt`, `project.definitions`, `history.canUndo` (`scenario.ts:112-249`). These are the minimal read API the Rust port must provide anyway, so the scenario observers double as the spec of the query surface.
4. `DYNAMIC_NODE_TYPES` is imported by the editor and never used (0 sites): delete.

---

## Caveats on the counts

- Import tables are from a regex over `import {...} from "$core..."` blocks in `.ts` and `.svelte` files under the three trees, excluding nothing (tests included). Sites are whole-word occurrences outside those import blocks, so symbols with common names (`Rect`, `Box`, `Value`, `Zone`, `Screen`, `Area`) may over-count.
- Model member counts combine a direct `graph.X` grep (148 `apply` and the rest) with a receiver-agnostic `.name` pass over the frontends. The receiver-agnostic pass also counts unrelated objects that share a method name, so it is an upper bound for members like `width`, `height`, `value`, `path`. Only the rows marked as model members were checked against the declarations.
- Chained calls split across lines (for example `NodeShell.svelte:92`) are not caught by `graph\.`; the receiver-agnostic pass catches them.
