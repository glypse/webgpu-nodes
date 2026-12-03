> Record of the Rust port, finished 2026-12. Kept for reference; the code and the AGENTS files are the current source.

# 05 - WGSL codegen and render plans: TS (current) vs Rust (older port)

TS root: `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/codegen/`
Rust root: `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/shader-graph/src/codegen/`

Read in full: all non-test TS codegen files, and all Rust codegen files (`generate.rs`, `plan.rs`, `program.rs`, `literals.rs`, `helpers.rs`, `target.rs`, `texture_read.rs`, `mod.rs`). TS runtime consumers were checked in `packages/runtime/src/{renderer,plan-walk,program,loops}.ts`.

Headline: the Rust port predates Repeat Passes as loops, so it has no loop plan node, no loop texture source, no loop probe, and no uniform-input update path. It also lacks the plan-key and reachable-shader-hash machinery, group-level frame-value hoisting, and the fractional-mip trilinear read. Rust is ahead on error reporting (Result instead of silent drops) and on the line-map offset.

---

## 1. Mapping

| TS                                                                          | Rust                                       | Notes                                                                                    |
| --------------------------------------------------------------------------- | ------------------------------------------ | ---------------------------------------------------------------------------------------- |
| `codegen/plan.ts` (545)                                                     | `codegen/plan.rs` (412)                    | Rust has no `PlanNode`/`LoopDecl`/`LoopItem`; no `planUniforms`/`planUniformInputs`.     |
| `codegen/program.ts` (265)                                                  | `codegen/program.rs` (387)                 | Same layout code. Rust adds `frame_value_refs` (TS puts `ref` on each field).            |
| `codegen/literals.ts` (92)                                                  | `codegen/literals.rs` (81)                 | Rust has no `UniformInput`, `uniformInputKey`, `uniformInputs`.                          |
| `codegen/helpers.ts` (61)                                                   | `codegen/helpers.rs` (77)                  | Same.                                                                                    |
| `codegen/texture-read.ts` (94)                                              | `codegen/texture_read.rs` (103)            | Rust lacks trilinear and the base-level shortcut.                                        |
| `codegen/generate.ts` (2061)                                                | `codegen/generate.rs` (2226)               | Largest gap.                                                                             |
| `codegen/plan-key.ts` (34)                                                  | none                                       | `planKey` (used by `packages/editor/src/lib/preview.svelte.ts:204`).                     |
| `codegen/dependencies.ts` (121)                                             | none                                       | `frameValueDependencies` cache, `SizeStability`.                                         |
| `codegen/index.ts` (6)                                                      | `codegen/mod.rs` (58)                      | Rust adds `Program` and `generate_program` (Rust-only wrapper).                          |
| `ShaderTarget` (generate.ts:503)                                            | `target.rs` (`ShaderTarget`, 39-45)        | Rust lacks the `LoopTarget` variant.                                                     |
| `Probe` (generate.ts:524-530)                                               | `target.rs` (51-152)                       | Rust `Probe` has `Socket`, `Simulation`, `Textures`; TS also has `loop`.                 |
| `frameValueField` (frame/program.ts:904)                                    | `frame_value_field` (frame/program.rs:935) | Same format `f_<ident>_<ident>`.                                                         |
| `editableScopes` (generate.ts:325), `reachableShaderHash` (generate.ts:342) | none                                       | Used by `packages/editor/src/lib/components/Editor.svelte:67-90` for recompile-skipping. |
| `TextureSource` loop kind (passes/sources.ts:101-108)                       | none (passes/sources.rs:141-172)           | Rust `TextureSource` has `Media`, `Render`, `State`, `Empty`.                            |

Existing Rust codegen tests (`crates/shader-graph/src/tests/codegen.rs`): an empty graph validates, UV into output, unlinked values as uniforms or literals, variadic add, int promotion, guarded division, switch, custom WGSL, repeat zone loop, counting simulation, simulation start/step passes, a simulation read in the frame pass, curve nodes for every float type, curve round-trip. Naga validation is a Rust dependency (`crates/shader-graph/Cargo.toml:21`).

Existing TS codegen tests: generate (naga-validates default and debug projects, edge wiring), plan-key (6 cases), plan-uniforms (7), frame-values (10), uniforms (5), program layout (3).

---

## 2. Missing in Rust

Exhaustive list, TS file:line.

### 2.1 Plan data structure

1. **Plan nodes as a tree with loops.** TS `plan.ts:85-130`: `PassDecl`, `LoopDecl {id, kind:"loop", iterations: FrameArg, max, items: LoopItem[], start, body, next}`, `PlanNode = PassDecl | LoopDecl`, `planPasses` (133-139), `planLoops` (142-148). Rust `plan.rs:96-104` has `passes: Vec<PassDecl>` (flat).
2. **`ResourceDecl` loop kind.** TS `plan.ts:71-81` (`texture`, `read: LoopRead`, `format`, `size`, `loop`). Rust `plan.rs:25-57` has no loop kind. Runtime checks `kind === "loop"` (`renderer.ts:428`, `plan-walk.ts:320,336`).
3. **`ResourceDecl` `media` kind lacks `video`/`time` in Rust?** It has them (`plan.rs:36-41`). Matches TS `plan.ts:48`. Not a gap.
4. **`PassDecl.simulation.stage`** exists in both. Not a gap.
5. **`RenderPlan.uniformInputs`** TS `plan.ts:167-168`. Rust `RenderPlan` (`plan.rs:96-104`) has no such field.
6. **`planUniforms` / `planUniformInputs`** TS `plan.ts:528-545`. No Rust equivalent. The editor uses these at `Editor.svelte:79,90` to update uniforms without recompiling.
7. **`planKey`** TS `plan-key.ts:14-34`. No Rust equivalent. Used by `packages/editor/src/lib/preview.svelte.ts:204`.
8. **`LoopTarget`** TS `generate.ts:497-503`. No Rust equivalent (`target.rs:39-45`).
9. **Loop probe kind** TS `generate.ts:527-528` (`kind:"loop"`, with `stage` start or step). Rust `target.rs:57-72` lacks it.

### 2.2 Codegen

10. **Repeat Passes emission (`emitStateZone`, `looping` branch)** TS `generate.ts:1457-1550`: loop items read as `loopSource` current/final, `iteration` frame value registered (1521-1528 via `state.frame?.iteration(...)` and `frameValueField(loopId, ITERATION_HANDLE)`), start/next passes writing `loopReadId` textures. No Rust equivalent.
11. **Passes zones in `emitDocumentBody`.** TS `generate.ts:1260-1267`: a loop's count and size inputs are frame values, so no pixel computes them. Rust `emit_document_body` has no such filter.
12. **`TextureSources` loop source** and `loopSource` / `loopReadId` / `loopId` usage. TS `generate.ts:15,1462,1472`; `passes/sources.ts:101-108`. Not in Rust (`passes/sources.rs` has no loop variant).
13. **`SizeStability` / `sizeStability`** TS `dependencies.ts:35-121`, used at `generate.ts:795-799` (`readsAtOwnSize`) and `generate.ts:1478-1482` (loop load exactness). Rust has no equivalent.
14. **`frameValueDependencies` cache** TS `dependencies.ts:14-33`, used by `plan.ts:277`. No Rust equivalent.
15. **Loop-containment in plan builder** (`insideOfSource`, `insideOfResource`, `containerOf`, `visitLoop`, `argLoops`, `refLoops`, `sizeLoops`) TS `plan.ts:247-509`. Rust `plan.rs:168-354` has no containment logic: every pass goes flat into the top list.
16. **Group-level frame-value hoisting.** TS `hoistsIn` / `hoistsOwn` / `holdsFrameSource` / `enclosedByZone` / `hoistingOf`, `generate.ts:1657-1790`, plus `emitGroupFunction` keying on `hoists` (`generate.ts:1832,1845`), and field names by path (`generate.ts:1175`: `frameValueField([...path, id].join("__"), handle)`). Rust `hoist_frame_values` returns early unless `path.is_empty()` (`generate.rs:1384`). Its doc (1370-1372) says group bodies are not hoisted.
17. **`isRefused` filter on links** TS `generate.ts:1316` using `frame/analysis.ts:170-172` (`isRefused`: a link giving a per-pixel value to a frame-value input is treated as missing; also used by `frame/program.ts:711`). Rust has no `is_refused` (grep of `crates/shader-graph/src` finds none).
18. **Simulation iteration frame value.** TS `generate.ts:1521-1528` only (loop). See 10.
19. **Texture fingerprint: loops.** TS `generate.ts:1630-1632` adds `loop:<loopId>` for `PASS_REPEAT_INPUT`. Rust `generate.rs:1785-1844` has `sim:` only.
20. **`readsTextures` node types.** TS `generate.ts:1557-1566`: `MEDIA_NODE_TYPES`, `SAMPLE_TEXTURE`, `TEXTURE_SIZE`, `SIMULATION_INPUT`, `SIMULATION_OUTPUT`, `PASS_REPEAT_INPUT`, `PASS_REPEAT_OUTPUT`, `RENDER_TEXTURE`. Rust `generate.rs:1747-1754` has `IMAGE`, `VIDEO`, `SAMPLE_TEXTURE`, `TEXTURE_SIZE`, `SIMULATION_INPUT`, `SIMULATION_OUTPUT`, then `RENDER_TEXTURE` checked separately (1773). Missing: `PASS_REPEAT_INPUT`/`PASS_REPEAT_OUTPUT`. Also Rust uses `h.ty.fixed()` (1768) where TS uses `h.type === "texture"` (1575); equivalent only if variable handles can't be textures.
21. **Group function key: hoists.** TS `generate.ts:1845` adds the path when hoisting. Rust key (`generate.rs:1906-1912`) has no hoist component.
22. **Fractional mip level (trilinear).** TS `texture-read.ts:28-37` (`TRILINEAR_SOURCE`, `texture_trilinear`), used at `texture-read.ts:81`. Rust `texture_read.rs` has only `BILINEAR_*`; `read_texture` (75-103) has no trilinear branch.
23. **Base-level shortcut for bilinear.** TS `texture-read.ts:23,74-79` (`BASE_LEVEL` regex). Rust has none (perf only).
24. **Loop item read at pixel only when size-stable.** TS `generate.ts:795-799` (`readsAtOwnSize`) used in `sampleAtPixel` at `generate.ts:782`. Rust `sample_at_pixel` (`generate.rs:520-532`) checks size equality only.
25. **Probe `loop` stage and `probeNode` for loops.** TS `generate.ts:1224-1232` (`probeZone?.outputId`, loop next stage). Rust `probe_node` (`generate.rs:1501-1516`) has no loop branch.
26. **Emitter zone variable names for passes zones.** TS `simulationVarNames` (1078-1087) gives `iteration`, `previous`, `current`, `next`, `skip`; `zoneVarNames` (1089-1097). Rust `zone_var_names` (435-443) only.

### 2.3 Uniforms

27. **Per-input uniform registry** TS `generate.ts:888-893` (`uniformInputs.set(name, {node, input, type, fallback})`), and `UniformInput` `literals.ts:82-92`. Rust `inputExpr` equivalent (`input_expr`, `generate.rs:661-687`) only calls `set_uniform`, with no input record.
28. **Uniform-input update path** (`planUniforms`) TS `plan.ts:528-538` (listed in 6).

### 2.4 Hashing and shader identity

29. **`reachableShaderHash`** TS `generate.ts:342-390` (includes `JSON.stringify(assets)`, root-reachable nodes/edges, group definitions, and `ignored` uniform-input values). Rust: none. The only Rust JSON hash is for the stdlib library (`library.rs:441-462`), unrelated.
30. **`hashDoc` memo** TS `generate.ts:277-318` (WeakMap keyed on the node array, invalidated by edit identity). No Rust equivalent.
31. **`editableScopes`** TS `generate.ts:325-332`. Rust: none (the caller passes `uniform_scopes` explicitly, `generate.rs:64`).
32. **`planKey`** TS `plan-key.ts:14-34` (see 7).

### 2.5 Errors

33. Rust is stricter about group/state failures (see Section 4), so nothing is missing there.

---

## 3. Different behaviour

### 3.1 Repeat Passes zones (the big one)

- **TS:** a `passes` zone is a `LoopDecl` containing `start`, `body`, `next` passes, with items in loop textures (`plan.ts:118-127`, `visitLoop` 453-509). Frame values read the iteration from the frame block (`generate.ts:1521-1528`). Its items are `loop` `ResourceDecl`s (`plan.ts:71-81`).
- **Rust:** `ZoneKind::Repeat | ZoneKind::Passes` both go to `emit_zone_loop` (`generate.rs:1002`). That is a per-pixel WGSL `for` loop over the whole subgraph, with variables in the shader. Items are never textures.
- **Which is more correct:** TS. It is the current design (loops of passes, one draw per pass, dynamic offsets). Rust's per-pixel loop is the old model and does not match the runtime (`plan-walk.ts:159,320,336`).

### 3.2 Fractional mip level read

- **TS** (`texture-read.ts:70-87`): a filterable format uses `textureSampleLevel` with the float level. A non-filterable f32 at a fractional level uses `texture_trilinear`, which blends the two levels (`texture-read.ts:28-37`). The base level skips the second read.
- **Rust** (`texture_read.rs:90-96`): rounds the level with `i32(round(level))` and does one bilinear read. So a Sample Texture at level 0.5 snaps to a level instead of blending.
- **Which is more correct:** TS (smooth blend, matches what a filterable sampler does, per its own comment `texture-read.ts:27`).

### 3.3 Loop-item read at pixel

- **TS** (`generate.ts:782`): a texture linked to a value is read exactly at the pixel only if its size equals the target's and, for loop items, the size is stable across iterations (`readsAtOwnSize`, 795-799; `SizeStability`, `dependencies.ts:52-121`). Otherwise it's sampled with clamping.
- **Rust** (`generate.rs:524`): exact read when `size == target_size`, no stability check. It can't occur today (no loop items), but it's a porting trap.
- **Which is more correct:** TS.

### 3.4 Hoisting in group instances

- **TS** (`generate.ts:1657-1790`): frame values inside group instances are hoisted too, with path-named fields and per-instance functions. The `hoists` flag keys the function (`generate.ts:1845`).
- **Rust** (`generate.rs:1384`): root only. Group bodies are computed per pixel.
- **Which is more correct:** neither is wrong. Rust is simpler and still correct (more ALU per pixel). TS is faster. Decide before porting; the frame-value block layout (`program.rs:193-218`) already supports more fields, so it's a codegen decision only.

### 3.5 `isRefused` link filter

- **TS** (`generate.ts:1316`): a group-node input whose link feeds a per-pixel value into a frame-value input is dropped. The input falls back to its stored value.
- **Rust:** no filter; such links are kept.
- **Which is more correct:** TS (it says so in `frame/analysis.ts:167-169`). Without it, Rust may compute a frame value from a per-pixel value.

### 3.6 Missing group definition

- **TS** (`generate.ts:1028-1029`, `1061`, `1805-1806`): silently returns, so the call has no `let` and a later reference is undefined WGSL (no error).
- **Rust** (`generate.rs:877-880`, `921-925`): fails with `CodegenError::Unsupported`.
- **Which is more correct:** Rust.

### 3.7 Unknown state item in a simulation zone

- **TS** (`generate.ts:1467,1540`): `index.get(...) ?? 0`, silent.
- **Rust** (`generate.rs:1133-1138`, `1161`, `1194`, `1224`): fails with `Unsupported`.
- **Which is more correct:** Rust.

### 3.8 Line map offset (real TS bug)

- **TS** (`generate.ts:2024-2041`): `preamble` entries include multi-line strings (group decls at 2024, helper fns at 2028, which join lines with `\n`). The offset is `preamble.length`, which counts array entries, not lines. Body `lines` entries can also hold newlines (statement arrays from node `wgsl`). So `lineMap` ranges are wrong whenever a group or helper exists.
- **Rust** (`generate.rs:2190-2208`): counts `\n` in preamble and body entries; line ranges are right.
- **Which is more correct:** Rust. Concrete TS fix: count `'\n'` in the joined preamble and body text.

### 3.9 Error channel

- **TS** `generateRenderPlan` / `generateShader` return values, with cycles thrown as a raw `Error` (`generate.ts:196`).
- **Rust** `Result<_, CodegenError>` (`generate.rs:44-50`, `plan.rs:394-396`, `generate.rs:2144-2146`). Cycle is `CodegenError::Cycle`.
- **Which is more correct:** Rust (typed, no throw).

### 3.10 Uniform value representation

- **TS** `UniformValue = number | [n,n] | [n,n,n] | [n,n,n,n]` (`literals.ts:55-56`); plan `uniforms` is a `Record` (`plan.ts:163`).
- **Rust** `UniformValue(Vec<f32>)` (`literals.rs:59-66`); plan `uniforms` is `Vec<(String, UniformValue)>` (`plan.rs:101`).
- Both store f32 in the block (`program.ts:159-162` declares every uniform field `f32`; `program.rs:237-239` the same). Equivalent. Rust is `f32`-cast at `literals.rs:73`, TS keeps f64 until upload. Equivalent in the block.

### 3.11 Helper emit order

- **TS** sorts with `localeCompare` (`helpers.ts:58`). **Rust** uses `BTreeMap` byte order (`helpers.rs:67-76`). Both deterministic; output text order may differ. No behaviour change.

### 3.12 Non-finite and range literals

- **TS** `scalarNumber` maps non-finite to 0 and clamps i32/u32 (`literals.ts:11-19`). **Rust** `scalar_number_of` (`types/node_data.rs:462-470`) does the same. i32 MIN literal (`literals.ts:6`, `tests` in `nodes/cpu.test.ts:58`) is covered by the clamp in both. Rust tests for i32 MIN: `tests/cpu.rs:131-134` (CPU side only); no WGSL literal test on Rust side. Same behaviour.
- Literal formatting: TS `String(n)` (`literals.ts:24`) vs Rust `number()` with exponent for |n| >= 1e15 or < 1e-6 (`literals.rs:16-22`). Both valid WGSL.

### 3.13 Probe key

- TS builds probe keys by joining path ids with `/` (`generate.ts:565-570`). Rust uses `path_key` (`target.rs:120-133`, `passes/sources.rs:56-62`), also a plain `/` join with no escaping. Both have the same ambiguity if an id contains `/`. TS's `TextureSources.pathKey` (`passes/sources.ts:224`) interns paths through a trie, which Rust lacks. Minor.

---

## 4. Rust better

1. **Typed errors instead of silent drops.** Missing group definitions and unknown state items fail (`generate.rs:877-880, 921-925, 1133-1138`); TS silently emits nothing (`generate.ts:1028, 1061, 1805, 1467`).
2. **Correct line map** (see 3.8): `generate.rs:2190-2208` vs `generate.ts:2037`.
3. **`Result` return from plan generation** (`plan.rs:394-396`), so a failing sub-shader stops the plan; TS has no such channel.
4. **Typed scalar and type enums** (`ScalarKind`, `UniformScalar`, `SimulationStage`, `SimulationMode` are enums, `generate.rs:266-294`, `target.rs:7-21`). TS uses string unions, also fine, but less checked.
5. **`ShaderSource` carries `line_map` per pass** (`plan.rs:83-84`, `PassDecl.line_map`). TS has no per-pass line map.
6. **`TextureBinding` naming by index into `Vec`** (`generate.rs:302-313`) avoids a `Map` plus `size` lookup; TS builds `runtime_texture_${size}` from `Map.size` (`generate.ts:853`), which is equivalent.

---

## 5. Rust-only / obsolete (native or wgpu-specific bits)

- **No wgpu-specific code in codegen.** Output is WGSL text plus layout data. The only "native" item is `naga` used for validation (`Cargo.toml:21`); TS validates with the naga CLI via `testing/wgsl.ts` (spawned process).
- **Rust-only wrapper:** `codegen/mod.rs:30-58` (`Program`, `generate_program`). TS has no equivalent in `codegen/index.ts`. The editor's use is through `generateRenderPlan`.
- **Rust-only:** `PassDecl.line_map` (`plan.rs:83-84`), `ShaderProgram` / `Program.line_map` (`program.rs`, `mod.rs:38`).
- **Obsolete:** Rust's per-pixel `emit_zone_loop` path for `ZoneKind::Passes` (`generate.rs:1002`). The TS model replaces it (see 3.1). Port the TS loop model, do not port this.
- **Obsolete-looking:** `RenderPlan::simulates()` (`plan.rs:113-117`), `RenderPlan::resource()`, `RenderPlan::target()` (`plan.rs:107-121`): helpers, not in TS. Keep if useful; not parity-relevant.
- **`Rc` and `Arc` plumbing** (`plan.rs:366`, `generate.rs:1244-1249`): Rust-only ownership, no behaviour.
- **`Probe` is `pub(super)`** (`target.rs:51-72`). Internal.

---

## 6. Plan shape: the TS fields the runtime reads

Source of truth: `packages/core/src/codegen/plan.ts` (types) and `packages/core/src/codegen/program.ts` (ShaderProgram). Consumers: `packages/runtime/src/renderer.ts`, `plan-walk.ts`, `program.ts`, `loops.ts`, `simulation.ts`.

### RenderPlan (plan.ts:159-171)

- `resources: ResourceDecl[]`
- `passes: PlanNode[]` (tree; consumers flatten with `planPasses`, `plan.ts:133`)
- `uniforms: Record<string, UniformValue>` (`renderer.ts:135,153,170`; `plan-walk.ts:132`)
- `uniformInputs: ReadonlyMap<string, UniformInput>` (not read by the runtime; used by `planUniforms` in the editor, `Editor.svelte:79,90`)
- `frame: FrameProgram` (`renderer.ts:133,168`; `plan-walk.ts:120`)

### ResourceDecl (plan.ts:37-82), discriminated by `kind`

- `transient`: `id`, `size: TextureSize`, `format: TextureFormat`, `mips?: true`
- `media`: `id`, `asset`, `video?: VideoPlayback`, `time?: FrameArg`
- `state`: `id`, `texture`, `read: StateRead`, `format`, `size`, `simulation: string`
- `loop`: `id`, `texture`, `read: LoopRead`, `format`, `size`, `loop: string`
- `empty`: `id`

### PlanNode = PassDecl | LoopDecl (plan.ts:130)

- `PassDecl` (plan.ts:85-99): `id`, `kind: "render"`, `program: ShaderProgram`, `reads: string[]`, `writes: string[]`, `simulation?: {id, stage?: "start"|"step"}`
- `LoopDecl` (plan.ts:118-127): `id`, `kind: "loop"`, `iterations: FrameArg`, `max: number`, `items: LoopItem[]`, `start: PlanNode[]`, `body: PlanNode[]`, `next: PlanNode[]`
- `LoopItem` (plan.ts:102-109): `id`, `texture`, `format`, `size`

### ShaderProgram (program.ts:79-100)

- `code`, `vertexEntry`, `fragmentEntry`
- `frame: UniformBlock` (binding 0; fields from `FRAME_FIELDS`, program.ts:104-111)
- `uniforms: UniformBlock` (binding 1)
- `frameValues: FrameValuesBlock` (binding 2; each field has `ref: FrameRef`; `renderer.ts`/`program.ts:180-186` pack from `values.ref(field.ref)`)
- `textures: {binding, source: TextureSource, sampleType}[]` (binding from 3)
- `samplers: {binding, filter, address}[]`
- `targets?: WgslType[]`

### UniformBlock (program.ts:35-40)

- `binding: number`, `size: number` (multiple of 16, min 16), `fields: Record<name, {offset, scalar: "f32"|"u32"|"i32", components: 1|2|3|4}>`

### TextureSource (passes/sources.ts:60-109), as the plan's `resources` / program `textures`

- `media`, `render`, `state`, `loop`, `empty`. Consumers test `kind`; `loop` and `state` also carry `texture`, `read`, `simulation` or `loop`.

### Program-level

- Nothing else. The runtime also reads `plan.passes` with `planPasses` (`renderer.ts:163,325,433`; `plan-walk.ts:145`).

Rust `RenderPlan` (plan.rs:96-104) has no `PlanNode` tree, so the Rust side must add `LoopDecl` and the `loop` kind before it can emit this shape.

---

## 7. Porting notes

1. **Plan serialisation.** The TS runtime still consumes this plan, so the Rust plan must serialise to the field names in Section 6. Use serde with `camelCase` and the same discriminants (`kind`). `UniformValue` must be `number | number[]`, not `Vec<f32>` as an opaque tuple.
2. **Loops are the main work.** Port `plan.ts:118-509` (LoopDecl, containment, `visitLoop`), then `generate.ts:1457-1550` (`emitStateZone` looping branch), `generate.ts:1521-1528` (iteration frame value), `generate.ts:1260-1267` (loop count/size inputs not computed per pixel), `TextureSource::Loop`, and `LoopTarget`/`Probe::Loop`.
3. **Retire the Rust `ZoneKind::Passes` per-pixel path** (`generate.rs:1002`). Route `Passes` to the loop model.
4. **`reachableShaderHash` and `planKey` are needed for the editor's cache** (`Editor.svelte:67-90`, `preview.svelte.ts:204`). Port `generate.ts:325-390` and `plan-key.ts:14-34`. Both key on the same plan data, so port them alongside the plan. `hashDoc` memo (`generate.ts:277-318`) can be replaced by Rust-side memo on `Arc` identity.
5. **Uniform-input update path.** Record `UniformInput {node, input, type, fallback}` in `input_expr` (TS `generate.ts:888-893`) and expose `plan_uniforms(plan, resolver)` (`plan.ts:528-538`) and `plan_uniform_inputs` (`plan.ts:541-545`). Without these the editor recompiles on every uniform edit.
6. **Trilinear read.** Port `TRILINEAR_SOURCE` / `texture_trilinear` (`texture-read.ts:28-37`) and the base-level shortcut (`texture-read.ts:23,74-79`). Rust's `read_texture` must take a float level and blend fractional levels, not round them.
7. **Size-stability.** Port `SizeStability` (`dependencies.ts:52-121`) and `readsAtOwnSize` (`generate.ts:795-799`) before adding loop items. `sample_at_pixel` must check stability, not just size equality.
8. **Group hoisting: decide first** (see 3.4). If porting TS behaviour, port `hoistsIn`/`hoistsOwn` (`generate.ts:1723-1790`) and add the `hoists` key component (`generate.ts:1845`). Fix `frame_value_field` naming to match TS's `[...path, id].join("__")`.
9. **Port the `isRefused` filter** (`generate.ts:1316`, `frame/analysis.ts:170`). Add `is_refused` to the Rust frame analysis.
10. **Fix the TS line map before the port** (`generate.ts:2037`), or keep Rust's newline-counting version (`generate.rs:2190-2208`) and let the editor use it.
11. **Keep the Rust error channel.** Return `Err` for missing definitions and unknown state items (`generate.rs:877, 921, 1133`). Do not reproduce the TS silent skips.
12. **`readsTextures` node list.** Add `PASS_REPEAT_INPUT` / `PASS_REPEAT_OUTPUT` and the full `MEDIA_NODE_TYPES` (TS `generate.ts:1557-1566`) when loops land. Rust currently lists `IMAGE`, `VIDEO` only.
13. **Texture fingerprint.** Add the `loop:` part (`generate.ts:1630-1632`) so loop instances get their own functions.
14. **Test parity.** Port the TS codegen tests (`plan-key.test.ts`, `plan-uniforms.test.ts`, `frame-values.test.ts`, `uniforms.test.ts`, `program.test.ts`, `generate.test.ts`) alongside the Rust ones. The Rust suite has no plan-key, plan-uniform or repeat-loop-texture tests (only `repeat_zone_generates_a_loop`, `tests/codegen.rs:141`, which is the per-pixel model).
15. **Keep Rust's `line_map` on passes** (`plan.rs:83-84`). It is extra, but useful for editor error mapping per pass.
