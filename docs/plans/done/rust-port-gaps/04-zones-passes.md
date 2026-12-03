> Record of the Rust port, finished 2026-12. Kept for reference; the code and the AGENTS files are the current source.

# 04. Zones and render passes: TS core vs Rust port

Scope: zones and passes. TS = `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src`. Rust = `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/shader-graph/src`. Read-only comparison; all line numbers are from the files as they stand.

Headline: zone analysis (membership, nesting, invalid links) and the texture resolution for Render Texture, Image/Video, Simulation and Index/Match is a close port. The Repeat Passes zone (`passes` kind) does not exist in Rust. Worse, Rust compiles it as a per-pixel repeat loop (`codegen/generate.rs:1002`), which gives wrong output rather than a missing feature.

---

## 1. Mapping

| TS (core)                                                                                                                                           | Rust (shader-graph)                                                                               | Notes                                                                                           |
| --------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------- |
| `zones/descriptors.ts` (zone kinds, boundaries, handles, item inputs/outputs, descriptors)                                                          | `zones.rs` 30-303                                                                                 | Constants, `ZoneKind`, `zone_items`, `build_zone_descriptor`                                    |
| `zones/analysis.ts` (`analyzeZones`, `computeZones`, `wouldCreateCycle`, `simulatingDefinitions`, `loopingDefinitions`, memo caches)                | `zones.rs` 305-795 (`analyze_zones`, `would_create_cycle`, `definitions_holding`, `zone_options`) | Algorithm is a line-for-line port. No memo caches in Rust.                                      |
| `zones/index.ts`                                                                                                                                    | `zones.rs` (single module)                                                                        |                                                                                                 |
| `passes/analysis.ts` (`PassAnalysis`: `link`, `renders`)                                                                                            | `passes/analysis.rs`                                                                              | `link` memo missing in Rust.                                                                    |
| `passes/sources.ts` (`TextureSources`, `TextureSource`, `IMPLICIT_RENDER`, `stateSource`, `loopSource`, `sourceFormat`, `sourceSize`, `readSource`) | `passes/sources.rs`                                                                               | Rust lacks the loop path entirely.                                                              |
| `passes/simulation.ts` (`SimulationRef`, `stateFormat`, `packState`/`unpackState`, `attachmentGroups`, `stateTextureId`, `stateReadId`)             | `passes/simulation.rs`                                                                            | Port is close.                                                                                  |
| `passes/textures.ts` (formats, `TextureSize`, `resolveSize`, `mipWeights`, `mipLevelCount`, `sameSize`, `isStorage`, `isRenderable`)                | `passes/textures.rs`                                                                              | `mipWeights`, `isStorage`, `isRenderable`, `sameSize`/`sameArg`, `isCanvasSize` absent in Rust. |
| `passes/item-size.ts` (`itemSizeHandles`, `sizeInputs`, `itemSizeInputIds`, `defaultSizeValues`, `storedSize`)                                      | `passes/item_size.rs`                                                                             | Port is close. `sizeNodeOf` (TS `zones/descriptors.ts:344`) has no counterpart.                 |
| `passes/loop.ts` (`loopTextureId`, `loopReadId`, `LoopRead`, `LoopStage`, `iterationSource`)                                                        | none                                                                                              |                                                                                                 |
| `passes/index.ts`                                                                                                                                   | `passes/mod.rs`                                                                                   |                                                                                                 |

Consumers of these modules (where "the runtime" reads them):

- TS: `codegen/generate.ts` (state/loop zone emission 1235-1490, passes sizes 1254-1262, `PASS_REPEAT_INPUT` at 1630), `codegen/plan.ts` (loop plan 456-492), `frame/program.ts` (iteration source 590, 689-693), `frame/analysis.ts` (247), `graph/model-zones.ts` (zone edits 182-190, 268-310, 340-352), `graph/frame-handles.ts`, `codegen/dependencies.ts` (`byId`, line 102), `codegen/program.ts` (`sampleTypeOf`, `sourceFormat`), `testing/evaluate.ts` (CPU reference, mips, loops), `runtime/src/plan-walk.ts` and `runtime/src/loops.ts` (iteration clamp, mips, `resolveSize`), `runtime/src/mips.ts` (`mipWeights`).
- Rust: `codegen/generate.rs` (zone dispatch 994-1010, `emit_zone_loop` 1019), `codegen/plan.rs` (pass plan), `codegen/program.rs` (`sample_type`), `frame/program.rs` (zone values 676-690, repeat step 850-915), `frame/analysis.rs` (250-262), `graph/model_zones.rs` (zone edits), `types/resolver.rs` (zone types).

---

## 2. Missing in Rust

### 2a. Repeat Passes (`passes`) zones: the whole kind

1. **Passes zones are compiled as per-pixel repeat loops.** Rust `codegen/generate.rs:1002` matches `ZoneKind::Repeat | ZoneKind::Passes => self.emit_zone_loop(...)`. TS treats passes like a simulation: stepped once per frame as many times as told, items in textures. TS `codegen/generate.ts:1235` (`keepsTextures` includes passes), `:1402` (`emitStateZone`), `:1460-1462` (`looping = zone.kind === "passes"`, `state.sources.loop(...)`). This is incorrect output, not a missing feature.
2. **No iteration frame value for passes.** Rust `frame/analysis.rs:260-262` returns "repeats passes, not a computation" for `Passes`; `frame/program.rs:683` returns `None` for `Simulation | Passes`. TS `frame/analysis.ts:247` (`PASS_REPEAT_INPUT && ITERATION_HANDLE` is a frame value), `frame/program.ts:689-693` (`iterationSource(loopId(...))`), `passes/loop.ts:37-39`.
3. **`TextureSources` never resolves passes boundary nodes.** Rust `passes/sources.rs:487-523` (`compute_output`) has arms for IMAGE/VIDEO, SIMULATION_INPUT/OUTPUT, REROUTE, GROUP_INPUT, NODE_GROUP, MATCH, RENDER_TEXTURE, INDEX_SWITCH and `_ => EMPTY`. TS `passes/sources.ts:363-366` maps `PASS_REPEAT_INPUT` to `loopItem(..., "current")` and `PASS_REPEAT_OUTPUT` to `loopItem(..., "final")`, with `loopItem` at `:632-644`.
4. **No `keptState` for passes.** Rust `passes/sources.rs:666` rejects any zone whose kind is not `Simulation` (`if analysed.kind != ZoneKind::Simulation { return None; }`). TS `passes/sources.ts:531-595` (`simulation()` and `loop()` share `keptState(path, zone, kind, textureId)`, with `analysed?.kind === kind` at `:553`).
5. **No loop texture ids or reads.** TS `passes/loop.ts:21` (`LoopRead = "current" | "next" | "final"`), `:24` (`LoopStage`), `:27-29` (`loopTextureId` = `loop:${id}:${item}`), `:32-34` (`loopReadId`), `:37-39` (`iterationSource`). None exist in Rust.
6. **No loop texture source variant.** TS `passes/sources.ts:98-108` (`TextureSource` kind `"loop"` with `texture`, `read`, `format`, `size`, `loop`) and `:800-807` (`loopSource`). Rust `passes/sources.rs:141-172` has only `Media`, `Render`, `State`, `Empty`.
7. **No `byId` lookup.** TS `passes/sources.ts:749-752` (`byId`), used by `codegen/dependencies.ts:102` and `codegen/plan.ts:280`. Rust has no equivalent method.
8. **No `sourceFormat` / `sourceSize` / `readSource` free functions.** TS `passes/sources.ts:809-831`. Rust has the equivalent as methods on `TextureSource` and `TextureResolution` (`sources.rs:174-219`), but those are missing the loop case (they'd need it once item 6 exists).
9. **Passes sizes are on the wrong node, and the output side has none.** TS `zones/descriptors.ts:303-321`: Repeat Passes Input has `iterations` (frame) and item inputs, no size inputs. TS `:323-338`: Repeat Passes Output has item inputs and then `sizeInputs(...)` for each item, with the comment "Here and not on the input, so an item can be sized by the iteration it's written in." Rust `zones.rs:253-279` does the opposite: Passes Input gets the size inputs (`:260-267`), and Passes Output (`:280-290`) has none.
10. **`sizeNodeOf` absent.** TS `zones/descriptors.ts:344-346` (passes → output, else input). Used by `graph/model-zones.ts:190, 296` and `scripts/stdlib/builder.ts:806`. Rust has no such function.
11. **Size edits and edge-dropping follow the wrong node.** TS `graph/model-zones.ts:182-190` (`setZoneItems`: size links are kept on `sizeNodeOf(zone.kind, input, output)`), `:295-296` (`setZoneItemSize` allows `keepsTextures`, i.e. passes, and writes to `sizeNodeOf`). Rust `graph/model_zones.rs:130` (`!(e.target == zone.input.id && sizes.contains(...))`, i.e. always the input) and `:279` (`set_zone_item_size` returns early for `zone.kind != ZoneKind::Simulation`). Passes items cannot be sized in the Rust editor at all.
12. **Iteration cap for passes missing.** TS `graph/limits.ts:12` (`MAX_PASS_ITERATIONS = 4096`), used by `zones/descriptors.ts:160` (`zoneMaxIterations`). Rust has no such constant; `zones.rs:133-139` (`zone_max_iterations`) applies `DEFAULT_MAX_ITERATIONS` (1024) to passes inputs too, since passes inputs carry no `max_iterations`.
13. **Readiness check excludes simulations only.** TS `passes/sources.ts:699-710` (`readsZoneState` `zoneOf`): `if (zone !== null && keepsTextures(...)) zone = null;` (passes and simulations are both excluded). Rust `passes/sources.rs:850-856`: `.filter(|zone| zone.kind != ZoneKind::Simulation)`. A value fed into a Render Texture from inside a passes zone is wrongly refused in Rust.
14. **No loop plan.** TS `codegen/plan.ts:75` (`LoopRead` in the pass-plan type), `:456-492` (loop state into pass resources, `loopReadId`, `attachmentGroups(state.items)` for stage starts and nexts). Rust `codegen/plan.rs` has no loop concept; its only "passes" are render passes.
15. **No items-sized-per-iteration.** TS `codegen/generate.ts:1262` (`zone.kind === "passes" && ...`) and `:1483` (`sameSize`/`sizeStability` checks for loop items). Depends on items 9 and 12.
16. **`carriesItem` for passes.** `zones/descriptors.ts:141-144` (`carriesItem` allows textures for `keepsTextures`, i.e. passes too). Rust `zones.rs:110-117` does the same logic, so this is fine; see the stale doc in section 3.

### 2b. Other missing helpers and constants

17. **`mipWeights`** (TS `passes/textures.ts:110-115`, used by `testing/evaluate.ts:526-527` and `runtime/src/mips.ts`). Not in the Rust crate. Rust has `mip_level_count` only (`passes/textures.rs:202-204`).
18. **`isStorage`** (TS `passes/textures.ts:58-60, 94-96`; `rg16float` and `r16float` are excluded), **`isRenderable`** (`:89-91`), **`isCanvasSize`** (`:162-165`). None in Rust.
19. **`sameSize` / `sameArg`** (TS `passes/textures.ts:137-160`, used by `codegen/generate.ts:37, 782, 1483`). Rust compares `TextureSize` by `PartialEq` (`passes/simulation.rs:132-135`). Equivalent for the cases the TS function sees, but the TS helper is what makes "same size as the pass" decisions explicit; Rust has no named equivalent.
20. **`ZONE_BOUNDARIES`, `ZONE_NODE_TYPES`, `FIXED_ZONE_HANDLES`** (TS `zones/descriptors.ts:56-90`). Rust has `ZoneKind::boundaries()` (`zones.rs:62-68`) and no `ZONE_NODE_TYPES` / `FIXED_ZONE_HANDLES` (`graph/model_zones.rs` `set_zone_items` builds the fixed handle list inline).
21. **`pairedInput`** exists in Rust (`zones.rs:103`). **`keepsTextures`** exists (`zones.rs:110`). **`itemSizeInputIds`** (`item_size.rs:93`) and **`defaultSizeValues`** (`item_size.rs:105`) exist.
22. **`clampIterations`** (TS `zones/descriptors.ts:165-168`; `Math.trunc`, `Number.isFinite`, floor 0). Rust clamps inline with `.min(MAX_ITERATIONS)` (`zones.rs:138`); no separate helper. Rust's `u32` removes the negative case.
23. **`attachmentGroups` / `MAX_COLOR_ATTACHMENTS`** exist in both.
24. **`TextureSources.sizing`** shape: TS passes `inputArg(path, nodeId, inputId, component?)` (`passes/sources.ts:169-174`); Rust passes a required `component: usize` (`sources.rs:89-95`). Video time uses `component` 0 in Rust (`sources.rs:776`) and undefined in TS (`sources.ts:654`). Probably equivalent, but the frame compiler must treat both the same.
25. **`IMPLICIT_RENDER`** is a `{ size, format }` object in TS (`sources.ts:60`); Rust splits it into `IMPLICIT_RENDER_FORMAT` (`sources.rs:33`) and a `CANVAS_SIZE` at the call site (`sources.rs:464`). Same behaviour.

---

## 3. Different behaviour

### 3a. Zone analysis (`zones`)

- **Same algorithm; ordering differs.** The four steps (pair boundaries, propagate flags to a fixed point, nesting and membership, leaving-links check) are the same in both (TS `zones/analysis.ts:295-490`, Rust `zones.rs:485-795`). Rust's `innermost` tie-break is the same too (smallest id among the deepest, via BTreeSet order vs TS `toSorted()` at `analysis.ts:350`).
- **Reason text differs.** TS `zones/analysis.ts:40-42`: "A repeat zone runs inside one pass, for each pixel: it can't repeat whole passes." Rust `zones.rs:319-320`: "Passes can't be repeated inside a repeat zone, which is one pixel's computation." TS `:42` "A simulation steps once a frame, so it can't be inside a zone." Rust `:318` "A simulation steps once a frame: it can't be inside a zone." User-visible strings; pick one.
- **Descriptor errors differ.** TS `zones/descriptors.ts:225-227` throws "zone boundaries are emitted structurally by codegen" from `wgsl`; Rust `zones.rs:186` substitutes `|_| Vec::new()`. TS fails loudly on a misuse; Rust emits nothing silently. TS is more correct here.
- **Membership is ordered by id in Rust.** `zones` is a `BTreeMap` (`zones.rs:378`) and flag sets are `BTreeSet`s, so `zones.values()` is sorted by zone id, while TS `Map`s iterate in document order (`analysis.ts:289, 439`). Results (membership, parents, invalid links) are the same; any consumer that iterates zones to emit code will differ in order. See section 6.
- **Topological order ties.** TS `topoOrder` (`analysis.ts:207-229`) takes `[...valid, ...implicit]` where `implicit` follows `zones.values()` insertion order; Rust `topo_order` (`zones.rs:438-472`) takes the same list but `implicit` is built from a `BTreeMap` (`zones.rs:540-543`). Only matters for cycles (which `wouldCreateCycle` prevents at link time, but a loaded file may contain one). In a DAG, the result is independent of the order.
- **Memoisation.** TS memoises analysis per array identity (`analysis.ts:84-113, 237-259`) and per definition-structure key (`:115-151`). Rust recomputes per `Instance`, which is itself cached (`passes/sources.rs:331-340`). Not a correctness difference; TS avoids recomputing for every codegen pass.
- **Simulation/looping definitions.** Both compute the fixed point over definitions nesting holding groups (`analysis.ts:139-148`, `zones.rs:348-358`). Rust's `definitions_holding` is written separately but the result is identical.

### 3b. Texture resolution (`passes`)

- **Provisional size during re-entry (Rust is less precise).** TS builds the simulation state once and sizes each item lazily through a getter with a `resolving` flag (`passes/sources.ts:561-577`). An item sized from its own simulation's state, or from another item of it, gets the canvas size only for that re-entrant read; the other items keep their real sizes. Rust (`passes/sources.rs:639-657, 682-686`) marks the whole simulation as `building`; any re-entrant call builds a provisional state where **every** item has `CANVAS_SIZE` and no `like`, and it is not cached. So a `State` source created during such a call carries the wrong size for items other than the one being sized. TS is more correct, and Rust also recomputes the provisional state on every re-entrant read.
- **Eager vs lazy sizing.** Same root cause: Rust computes `item_sizing` inside `build_simulation` (`sources.rs:682-686`), TS defers it. Eager is fine once the re-entry case is fixed to TS's per-item behaviour.
- **Unknown resource / missing frame value.** TS `passes/textures.ts:190-191` throws "Unknown resource ... in a size." and `:181` throws when a frame value is needed but none computed. Rust `passes/textures.rs:245-246` falls back silently to the canvas (`unwrap_or(env.canvas)`), and `:234-235` maps a missing frame value to `NaN`, which `pixels()` turns into 1 pixel (`:207-214`). TS is more correct: a silent 1-pixel texture is a worse failure than an error.
- **`pixels()` on NaN.** TS `textures.ts:168-170` returns `NaN` (`Math.min(Math.max(1, NaN), max)` is NaN). Rust returns 1 (`textures.rs:209-211`). Different, see above.
- **Stored item format.** TS `passes/sources.ts:581` uses `item.format ?? stateFormat(type)` with no validation. Rust `passes/sources.rs:688-693` checks `TextureFormat::from_id`, logs `log::warn!`, and falls back to `state_format(ty)`. Rust is more defensive but the fallback silently changes the texture the author chose; the log is the only signal.
- **`reads_zone_state` passes exclusion.** See 2a item 13. TS excludes passes (`sources.ts:706-708`), Rust does not (`sources.rs:850-856`). Rust is wrong here.
- **Video time.** TS `passes/sources.ts:653-656` reads the frame value with no component; Rust `sources.rs:772-777` reads component 0. Same value for a scalar time input.
- **`render_texture` run order.** Both compute `attachmentGroups(items)` over the Render Texture's items in order (TS `sources.ts:429-430`, Rust `sources.rs:554-557`). Same.
- **`renders()` order.** TS `passes/analysis.ts:89-127` returns a `Map` in insertion order (walk order). Rust `passes/analysis.rs:84-102` returns a `BTreeMap` (sorted by texture id). The set is the same, the order is not. See section 6.
- **`link` memo.** TS `passes/analysis.ts:33-58` memoises per path and edge, with edge-equality fallback. Rust recomputes each call. Same results; perf only.
- **`media()` asset lookup.** TS uses a `Map` of assets (`sources.ts:213`). Rust scans `project.assets` each call (`sources.rs:757`). Same result.
- **Media texture id formatting.** TS interpolates `String(video.start)` / `String(video.speed)` (`sources.ts:160`); Rust uses Rust's `Display` for `f64` (`sources.rs:66-76`). These agree for ordinary values but may differ for very large or tiny floats, which then name different textures. Same id is needed only within one build, so this is low risk.

### 3c. Item sizes and descriptors

- Size input ids and `frame` flags match: `scale:` / `pixels:` / `like:` handles (TS `item-size.ts:16-18`, Rust `item_size.rs:52-58`); `scale` and `pixels` are `frame`, `like` is not (TS `item-size.ts:30-34`, Rust `item_size.rs:73-86`).
- Simulation Input size inputs follow the items' inputs (TS `zones/descriptors.ts:276-279`, Rust `zones.rs:228-237`). Same order.
- Repeat Input: default `maxIterations` (TS `:242`, Rust `zones.rs:213-214`). Same.

---

## 4. Rust better

- **Typed texture formats.** `TextureFormat` is an enum with `from_id`, `of_scalar`, `texel_bytes`, `sample_type` (`passes/textures.rs:6-133`). TS uses a string union with runtime `endsWith` checks (`textures.ts:70-86`). Compile-time exhaustiveness; a bad id is a `None` instead of a silent string.
- **Exact mip level count.** Rust `mip_level_count` uses `ilog2` on integers (`textures.rs:202-204`); TS uses `Math.floor(Math.log2(...))` (`textures.ts:117-119`). Integer arithmetic has no float edge cases.
- **Deterministic iteration of pass/zone maps.** `BTreeMap` / `BTreeSet` for `zones`, `renders`, and flag sets (`zones.rs:378`, `passes/analysis.rs:84`, `sources.rs:245`). Output order does not depend on hashing or insertion history (see section 6 for the trade-off).
- **Explicit `Weak` back-reference for sizing.** `TextureSources` holds `Weak<dyn FrameSizing>` (`sources.rs:270, 287-296`), avoiding an `Rc` cycle between the frame compiler and the texture resolver. The TS equivalent is an optional mutable property (`sources.ts:210`).
- **Warned fallback for stored formats.** See 3b. Better observability, arguably.
- **Iteration limits as `u32`.** `MAX_ITERATIONS` clamp (`zones.rs:138`) and `u32` make a negative cap unrepresentable. TS needs `clampIterations` (`descriptors.ts:165-168`).

---

## 5. Rust-only or obsolete

- `passes/sources.rs:182-196` (`TextureSource::format`, `size`, `id`): accessor methods the TS has as free functions (`sourceFormat`, `sourceSize`). Rust-only shape, not obsolete.
- `passes/item_size.rs:40-47` (`node_size_handles()`): Rust function returning the constants TS keeps as `NODE_SIZE_HANDLES` (`item-size.ts:11`).
- `passes/simulation.rs:107-121` (`Attachment` trait) and `sources.rs:98-114` (`RenderItem`): helpers for `attachment_groups`. TS passes plain objects with an optional `size`.
- `passes/simulation.rs:153-212` (tests) and `zones.rs` `pub use crate::graph::MAX_ITERATIONS` (`zones.rs:49`): Rust-side only.
- `passes/sources.rs:33` (`IMPLICIT_RENDER_FORMAT`) and `:464-465`: split of TS `IMPLICIT_RENDER` (`sources.ts:60`).
- Obsolete or stale in Rust: `zones.rs:114` doc says "only a simulation's may be a texture", which is wrong for the passes kind the Rust code already names (`zones.rs:110-117`). The module header (`zones.rs:1-19`) describes repeat and simulation zones and no passes zone (its own doc text at `zones.rs:55-57` does).
- Obsolete in TS: `passes/textures.ts:103-104` has a stray doc comment ("How many levels a full mip chain of a texture of this size has.") sitting above the `mipWeights` doc, not above `mipLevelCount` at `:117`. Fix when porting.

---

## 6. Porting notes

1. **Recursion.** `readsZoneState` (TS `passes/sources.ts:694-741`, Rust `sources.rs:818-909`) recurses through `visit` along feed edges and group nesting, with a `done` map keyed on the closed-zone set. Deep graphs will recurse deeply; WASM stacks are small. Convert to an explicit stack, or keep it recursive and cap depth.
2. **Mutual recursion in `input` / `output`.** Both resolve through each other (`sources.ts:317-341`, `347-401`). The `visiting` guard (`sources.ts:754-772`, Rust `sources.rs:917-929`) returns "A texture can't depend on itself." Port the guard exactly, including that the result is not cached for the cycle key.
3. **Group nesting recursion.** `renders()` walks nested groups recursively (`analysis.ts:93-119`, Rust `analysis.rs:104-146`). The inner loop is a BFS over `queue`; recursion depth equals group nesting depth, which is small.
4. **Hash-order iteration.** Rust uses `HashMap` / `HashSet` for `zone_of_boundary`, `node_zone`, `invalid`, `reasons`, `unpaired`, `instances`, `resolved`, `visiting`, `simulations`, `building`, `zone_state` (`zones.rs:380-388`, `sources.rs:263-268`). These are only looked up, or iterated into another unordered set/map. Check that any future code iterating them (for example to emit WGSL) sorts first. `reasons` (`zones.rs:780-786`) is built by iterating `invalid`, which is a `HashSet`; the output is a map so this is safe.
5. **Insertion order vs sorted order.** TS `Map` / `Set` iterate in insertion order (document order for zones; walk order for `renders`). Rust uses `BTreeMap` / `BTreeSet` (sorted by id). The membership and invalid-link results are the same; the order of `renders()` and of zones (and therefore of emitted passes and WGSL) is not. Pick one canonical order and make both sides use it, or the golden outputs will drift.
6. **Memo identity.** TS memoises `analyzeZones` and `simulatingDefinitions` on array identity and on a structural key (`zoneStructure`, `analysis.ts:94-113`) so that moving a node does not invalidate analysis. Rust has no such cache; if the Rust side ever caches analysis across edits, it needs the same structural key, or every move will recompute.
7. **Path keys.** TS interns paths in a numeric trie (`sources.ts:216-238`), so keys never collide. Rust joins with `/` (`sources.rs:55-62`), so a node id containing `/` could collide with a path. Check the id grammar, or port the trie.
8. **Reentrant simulation build.** Rust uses `building` and `provisional` (`sources.rs:639-657`) to break the cycle; TS uses a lazy per-item getter with `resolving` (`sources.ts:561-577`). Port TS's behaviour (section 3b), not Rust's: it is the more precise one and it avoids rebuilding the provisional state on each read.
9. **`RefCell` discipline.** Rust holds `RefCell` borrows across calls in a few places (`sources.rs:645-649` takes a `borrow()` and returns the clone; `sources.rs:820-821`). The current code drops borrows before recursing, but the pattern is fragile. Keep the "compute, then insert" shape.
10. **Clones.** Rust `memo` returns a clone of the whole `TextureResolution` on every hit (`sources.rs:917-920`), and `renders()` clones its cache (`analysis.rs:85-87`). Both hold `Vec`s and `String`s, so hot paths will copy. Consider `Rc` for the resolution, as `instance()` already does.
11. **Number formatting for ids.** Media and render ids use float `Display`. Keep it identical to JS `String()` for the values the project can hold, or change the id scheme on both sides.
12. **Float semantics.** `pixels()` in TS returns NaN for NaN input; Rust returns 1. Pick one. TS's error on a missing frame value is the safer behaviour (section 3b).
13. **Stored format validation.** Rust warns and falls back; TS trusts the saved string. Pick one. Validation at load time (in `graph/schema` on both sides) is cleaner than a fallback at resolve time.
14. **Analysis cost.** Rust `analyze_zones` runs once per `Instance` (`sources.rs:376`), and `zone_options` recomputes both fixed points per instance (`zones.rs:333-338`) since it is called inside `document_instance`. Hoist it to once per project.
15. **`topo_order` ties.** Only matters for cyclic input. Note that TS builds `implicit` from `Map` order and Rust from `BTreeMap` order.
16. **What to port first.** In order: (a) passes zone kind end-to-end (descriptors with size inputs on the output, `sizeNodeOf`, `MAX_PASS_ITERATIONS`, `readsZoneState` exclusion, `keptState` for passes, loop texture sources, `loopItem`); (b) remove the `ZoneKind::Passes` arm from `generate.rs:1002`; (c) frame iteration value for passes (`frame/analysis.rs:260`, `frame/program.rs:683`); (d) the editor's `set_zone_item_size` gate (`model_zones.rs:279`) and the size-edge owner (`model_zones.rs:130`); (e) `mipWeights`, `isStorage`, `isRenderable`, `sameSize`.
