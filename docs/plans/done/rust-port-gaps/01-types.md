> Record of the Rust port, finished 2026-12. Kept for reference; the code and the AGENTS files are the current source.

# 01 Types and enums: TS core vs Rust port

TS root: `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src`
Rust root: `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/shader-graph/src`

Line numbers are from `cat -n` of the files as they are now. Cross-area references (zones, graph, nodes, passes) are cited where a type-system rule depends on them.

---

## 1. Mapping

| TS file                                                                                                                  | Rust file(s)                                                                                                                             |
| ------------------------------------------------------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------- |
| `types/values.ts` (WGSL types, kinds, join/fit/convert, texture socket)                                                  | `types/values.rs`                                                                                                                        |
| `types/descriptors.ts` (handles, type variables, NodeInputDef/OutputDef, WgslCtx, CpuCtx, NodeDescriptor, pickableTypes) | `types/descriptors.rs`; handle structs in `types/node_data.rs`                                                                           |
| `types/node-data.ts` (NodeData, InputValue, withDefaults)                                                                | `types/node_data.rs`                                                                                                                     |
| `types/controls.ts` (InputControl, inputControl, enumValue, knownEnum, isUniformControl)                                 | `types/descriptors.rs` (InputControl, input_control, is_uniform); `types/node_data.rs` (enum_value); `nodes/builders.rs:11` (known_enum) |
| `types/resolver.ts` (TypeResolver, highest/fit, group/zone resolution, unavailableEdges, bindings)                       | `types/resolver.rs`                                                                                                                      |
| `types/index.ts`                                                                                                         | `types/mod.rs`                                                                                                                           |
| `enums/shape.ts` (ownerChain, isUnder, fitVariants, availableVariants, hiddenInputsOf, shownApart)                       | `enums.rs:172-356`                                                                                                                       |
| `enums/analysis.ts` (Match/Width Switch/EnumDocument, enumOfOutput, constantAt, matchedCase, liveEdges)                  | `enums.rs:1-170`                                                                                                                         |
| `enums/usage.ts` (groupConstants)                                                                                        | `enums.rs:358-405`                                                                                                                       |
| `enums/index.ts`                                                                                                         | `enums.rs` (single module)                                                                                                               |
| `graph/upstream.ts` (visitUpstream, used only by TypeResolver)                                                           | none                                                                                                                                     |
| `graph/values.ts` (readComponent, withComponent, componentKeys)                                                          | `types/node_data.rs` (InputValue::component, with_component)                                                                             |
| `zones/descriptors.ts` (zone item typing, carriesItem, keepsTextures)                                                    | `zones.rs:110-180`                                                                                                                       |
| `graph/schema.ts:44-125` (valibot shapes for handles, zone items, NodeData)                                              | `serde` derives on the structs above; no separate schema                                                                                 |

Tests: TS has `types/{resolver,values,controls,invalidation}.test.ts`, `enums/{match,type-owner}.test.ts`. Rust has in-file tests in `types/values.rs:351-385` and `tests/enums.rs`. The other TS test files were not compared test-by-test.

---

## 2. Missing in Rust

### Types: values (`types/values.ts`)

- **Value/socket split is absent.** TS has `WgslType` (values only, `values.ts:20-22`) and `SocketType = WgslType | "texture"` (`values.ts:29-34`). Rust uses one `WgslType` enum that includes `Texture` (`values.rs:50-55`). See section 3.
- `socketKind(type)` (`values.ts:109-111`): no equivalent.
- `SCALAR_TYPES = ["f32","i32","u32","bool"]` (`values.ts:51`): no equivalent.
- `isWgslType(value)` (`values.ts:113-115`): Rust `WgslType::from_id` (`values.rs:74-76`) covers parsing, but there is no separate type guard.
- `WGSL_DEFAULTS` (`values.ts:145-147`): Rust has `WgslType::zero()` (`values.rs:222-225`) as a method only, no table.
- `WGSL_COMPONENTS` (`values.ts:126-128`): Rust `components()` only.
- `SCALAR_KINDS` as an ordered array (`values.ts:11`): Rust `ScalarKind` derives `Ord` instead (`values.rs:11-18`). Equivalent ordering, no array.
- `isSocketCompatible(source, target)` (`values.ts:164-168`): folded into `is_connection_compatible` (`values.rs:232-240`). Behaviour matches (section 3 notes one edge). Not missing, but there is no separate socket-level entry point.
- `TEXTURE` string constant (`values.ts:29`): replaced by the `Texture` variant. Not a gap.

### Types: descriptors (`types/descriptors.ts`)

- `withType(handle, type | null)` (`descriptors.ts:113-118`): sets or clears (makes inferred) a handle's type. No Rust helper. Rust builds `HandleType::Inferred` directly (`node_data.rs:212-215`).
- `valueTypes(types)` (`resolver.ts:345-349`, exported): Rust has the same filter inline as a closure in `resolver.rs:459-465`. Not exported, so nothing else can call it.
- `WgslCtx.convert(expr, source, target)` (`descriptors.ts:368-369`): no method on `WgslCtx` in Rust. The free function `convert_var` exists (`values.rs:247`), but node code cannot reach it through the ctx.
- `WgslCtx.fn(name, source)` (`descriptors.ts:387`): Rust names it `define_fn` (`descriptors.rs:364`). Renamed, not missing.
- `WgslCtx.param(key, value: number | readonly number[])` (`descriptors.ts:382`): Rust accepts only `&[f64]` (`descriptors.rs:358`). The scalar overload is missing.
- `WgslCtx.constant` and `isPresent` (`descriptors.ts:367-376`): present (`descriptors.rs:350-354`, `341-343`).
- `HandleDef` `viewer` on `GroupHandleDef` (`descriptors.ts:106-110`): present as `Option<bool>` (`node_data.rs:296-298`) but TS only allows the literal `true` (`graph/schema.ts:79-83`). See section 3.
- `ZoneItem.format: TextureFormat` and `ZoneItem.size: "scale" | "pixels"` (`descriptors.ts:89-99`): Rust `Handle.format` / `Handle.size` are `Option<String>` (`node_data.rs:299-303`). The types are missing; the values are not validated.
- `NodeColorWidget.modes[*].space: ColorMode` (`descriptors.ts:304-307`, `color/modes.ts:11-18`): Rust `ColorWidgetMode.space` is a `String` (`graph/document.rs:39-42`). Typed enum missing.
- `NodeWidget` `items` widget (`descriptors.ts:301-302`): present as `NodeWidget::Items` (`descriptors.rs:249-250`). Doc comment differs (section 3).
- `SAMPLER_FILTERS` and `SAMPLER_ADDRESSES` arrays (`descriptors.ts:423-426`): Rust enums have `id()` (`descriptors.rs:290-315`) but no `ALL` list. Needed by anything that iterates options (UI or schema).
- Typed `NodeData.note` and `NodeData.tint` (`node-data.ts:49-52`, `tint` typed `FrameTint` from `frames/analysis.ts`): Rust has no typed fields; see section 3.5.
- TS type-only helpers `defineNode`, `defineSetting`, `InputDef<I>`, `VariadicInputDef<I>`, `OutputDef<O>` (`descriptors.ts:250-252`, `507-513`, `516-522`): compile-time only. Nothing to port; Rust has builders instead (`descriptors.rs:520-600`).

### Types: node data (`types/node-data.ts`)

- `NodeData.note` (`node-data.ts:49-50`) and `NodeData.tint` (`node-data.ts:51-52`): missing as typed fields. Rust keeps them in `NodeData.extra` (`node_data.rs:404-405`) and reads them through `graph/frames.rs:124-141`.
- `withDefaults` for the `types` field: see section 3.

### Types: controls (`types/controls.ts`)

- `knownEnum(ctx, id, variants)` (`controls.ts:77-86`): exists in Rust as `nodes/builders.rs:11-19`, not in the types module. Semantics match (section 3 notes a small difference).

### Types: resolver (`types/resolver.ts`)

- **`TypeResolver.invalidate(nodeIds, allEdges)`** (`resolver.ts:534-564`): missing. Rust only has `clear()` (`resolver.rs:83-89`), which empties the whole cache. Called from about nine sites in `graph/model*.rs` (for example `graph/model.rs:113, 147, 187, 233`). TS invalidation also follows:
    - links downstream (`resolver.ts:549-550`),
    - a Repeat Input to its Repeat Output (`resolver.ts:551-553`, via `pairedOutputId`),
    - a group's nodes to the group nodes that instance its definition (`resolver.ts:554-562`).
- **`TypeResolver.computeAll(nodes, allEdges, bindings)`** (`resolver.ts:567-585`): missing. Rust has no bulk API.
- **`visitUpstream` pre-pass** (`graph/upstream.ts:8-30`, used at `resolver.ts:474-479`): missing. TS walks the dependency graph iteratively so the memoised recursion starts with all dependencies known and stays shallow. Rust recurses directly (`resolver.rs:107-132` to `resolver.rs:341-502` to `source_handle_type` to `resolve`). See section 6.
- `resolveNodeTypesUncached(node, incoming, data, bindings)` (`resolver.ts:498-512`): Rust `resolve_with(project, node, data, bindings)` (`resolver.rs:136-152`) takes no `incoming`. It reads incoming edges from the project. Callers cannot supply edges that are not yet in the document.
- `clearCache()` (`resolver.ts:522-525`): same as Rust `clear()`. Not a gap.
- `inferHandleType` (`resolver.ts:515-519`): present (`resolver.rs:155-166`).
- `unavailableEdges` (`resolver.ts:378-394`): present (`resolver.rs:505-524`).

### Types: group and zone typing

- Group node `frame` flags: TS `nodes/groups.ts:150-156` sets `frame: true` on a group node's inputs whose value reaches an input that needs a frame value, via `frameHandleIds` (`graph/frame-handles.ts:28-37, 146`). Rust `nodes/dynamic.rs:421-427` sets only `fallback` on group inputs, never `frame`. The Rust frame analysis checks `input.frame` on the target descriptor (`frame/analysis.rs`, `link`), so a per-pixel value linked into a group's frame-needing input is not rejected. `frameHandleIds` has no Rust counterpart.
- Zone item validation: TS `zones/descriptors.ts:142-157` (`carriesItem`, `zoneItems`) is present in Rust as `zones.rs:110-130`. Equivalent. Not a gap.
- TS connection rule for dropping a texture on a zone's "new item" handle (`graph/model.ts:218-232`, `keepsTextures(zoneKindOf(...))`): no matching branch in Rust `is_valid_connection` (`graph/model.rs:1090-1125`). Rust has `carries_item` in `graph/model_zones.rs:106`, which may cover it at a different point. Not verified end to end.

### Enums (`enums/*.ts`)

- `nextVariantValue` (`enums/analysis.ts:39-41`): present in Rust (`enums.rs:39-47`). Not a gap.
- `isUnder`, `ownerExists`, `offeredFor`, `offeredAlways`, `variantTypes`, `fitVariants`, `typeOwners`, `hiddenInputsOf`, `shownApart`, `availableVariants`, `ownerChain`: all present in Rust (`enums.rs:172-356`). Not gaps.
- `EnumDocument.nodesById` and `edgesByTarget` maps (`enums/analysis.ts:44-54`): Rust uses slices with linear search (`enums.rs:52-81`). Not missing semantically; see section 3.

### Nothing else missing in the core type rules

- `bindingsKey`, `completeBindings`, `boundType`, `canCompile`, `inputDefaultType`, `inputFamilyKey`, `pickableTypes`, `settingValue`, `TOGGLE_VARIANTS`, `COLOR_DISPLAYS`, `TYPE_SETS`, `typeSetOf`, `withDefaultType`, `makeType`, `joinTypes`, `fitType`, `highestType`, `convertVar`, `wgslTypeName`, `VEC_TYPES`, `FLOAT_VEC_TYPES`, `NUMERIC_TYPES`, `SIGNED_TYPES`, `INTEGER_TYPES`, `isUniformControl`, `inputControl`, `enumValue`: all present in Rust with matching names (snake_case).

---

## 3. Different behaviour

### 3.1 Inferred handle JSON shape (highest priority)

- TS: an inferred handle has no `type` key. `GroupHandleSchema` makes `type` optional (`graph/schema.ts:79-83`), `HandleTypeSchema` is a union of `SOCKET_TYPES` or `{variable}` (`schema.ts:67-70`), and `types/descriptors.ts:75` defines `HandleType` as `SocketType | {variable}`. The "inferred types left unwritten" rule means JSON omits the key.
- Rust: `Handle<T>.ty` is required with `#[serde(rename = "type")]` and no default (`node_data.rs:272-273`). `HandleType::Inferred` serialises as `{"inferred": true}` (`node_data.rs:198-204`). On read, a TS-written handle with no `type` fails to deserialise. On write, Rust emits a shape TS cannot read.
- Verdict: TS is the spec. Rust should make `type` `Option<HandleType>` with `skip_serializing_if`, and drop the `Inferred` variant. Saved-file compatibility is not needed (pre-alpha), but the JSON schema must match TS, or fixtures will not load.

### 3.2 Value types vs socket types

- TS separates `WgslType` (no texture) from `SocketType` (with texture). Constrained positions use the value type: `HandleDef.type` (`descriptors.ts:16`), `TypeVariable.types` (`descriptors.ts:68`), `TypeOwner.types` (`descriptors.ts:171`), `EnumVariant.types` (`descriptors.ts:158`). `graph/schema.ts` enforces this: `HandleSchema.type` is `picklist(WGSL_TYPES)` (`schema.ts:65`), `TypeVariableSchema.types` is `listOf(picklist(WGSL_TYPES))` (`schema.ts:85-90`).
- Rust: one `WgslType` with a `Texture` variant (`values.rs:50-55`). Custom sockets, type variables and variant type lists all accept `texture` without a check. Custom WGSL sockets would then be allowed to carry a texture type, which the TS schema forbids.
- Verdict: TS is more correct. Port with two types (`ValueType` and `SocketType`), or a validation step at load.

### 3.3 Zone item `format` and `size`

- TS: `ZoneItemSchema` validates `format` against `TEXTURE_FORMATS` and `size` against `["scale","pixels"]` (`graph/schema.ts:72-77`).
- Rust: `Handle.format` and `Handle.size` are free `Option<String>` (`node_data.rs:299-303`).
- Verdict: TS is more correct. Use typed enums (`TextureFormat` already exists in Rust at `passes/textures.rs:7-22`).

### 3.4 NodeData: unknown keys and unbounded numbers

- TS `NodeDataSchema` is a `strictObject` (`graph/schema.ts:127`). `maxIterations` must be an integer in `[0, MAX_ITERATIONS]`; `cases` an integer in `[1, MAX_CASES]` (`schema.ts:132-136`). `VectorValue` also uses `strictObject` with x, y, z, w (`schema.ts:110-118`).
- Rust: `NodeData` has a `#[serde(flatten)] extra` catch-all (`node_data.rs:404-405`), so unknown keys are accepted and kept. `max_iterations: Option<u32>` and `cases: Option<u32>` are unbounded (`node_data.rs:374-379`). `VectorValue` has no `deny_unknown_fields`.
- Verdict: TS is more correct for validation. The `extra` catch-all exists because `note`/`tint` are untyped in Rust (see 3.5).

### 3.5 Frame `note` and `tint`

- TS: typed `NodeData.note: string` (max length) and `NodeData.tint: FrameTint` (`node-data.ts:49-52`, `schema.ts:150-151`).
- Rust: read and written through the catch-all (`graph/frames.rs:124-141`). `frame_tint` returns `None` for an unknown id instead of rejecting it, and `frame_note` drops empty strings.
- Verdict: TS is more correct. Give them typed fields.

### 3.6 `withDefaults` (`node-data.ts:67-78` vs `node_data.rs:428-449`)

- TS: `{...defaults, ...data, values: merged, settings: merged}`. If `data.types` exists, it replaces `defaults.types` wholesale. A `label` in `defaults` survives when `data` has none.
- Rust: `data.label` is overwritten with `self.label` even when it is `None` (`node_data.rs:431`), so a default label is dropped. `types` is merged (`node_data.rs:446`), not replaced.
- Verdict: TS matches the spec of "data with defaults filled in where it has no value of its own". Rust's label handling is a bug. Rust's `types` merge is arguably better, but it is a change and should be chosen on purpose.

### 3.7 `enumValue` / `enum_value` with no stored value

- TS: `Number(undefined)` is `NaN`, so the first variant is picked (`controls.ts:53-60`). This is used by `groups.ts:150`.
- Rust: `stored.map_or(0, as_i64)` (`node_data.rs:452-460`), so a missing value is treated as 0 and the variant with value 0 is picked if it exists, even when it is not first.
- For `group_constants`, both sides default to 0 (`enums/usage.ts:29` and `enums.rs:384-389`), so they agree there.
- Verdict: TS matches the documented rule ("the first one when it isn't one"). Rust differs only for enums whose value 0 is not first. Make Rust return the first variant when nothing is stored.

### 3.8 Enum variant values: integer vs finite number

- TS: `EnumVariant.value` and `owner.value` are any finite number (`schema.ts:44-57`). `enumValue` truncates the stored value (`controls.ts:57-58`), so a variant of `1.5` can never match.
- Rust: `i64` (`node_data.rs:147-149`, `174-177`). A non-integer fails to load.
- Verdict: Rust is more correct. Values are compiled as integers. TS should constrain `value` to integers.

### 3.9 `highestType` with an empty `allowed` list

- TS: `highestType` returns `fallback` (`"f32"`) when `values` is empty (`types/values.ts:248-258`).
- Rust: returns the joined candidate type when `allowed` is empty (`values.rs:336-348`).
- Verdict: no caller passes an empty `allowed` list, so this is not reachable today. Pick one, and document it.

### 3.10 CPU numeric conversions (descriptor contract)

- TS: `asKind` (`nodes/cpu.ts:28-38`) wraps integers (`Math.trunc(n) | 0`, `>>> 0`). `convertNumber` (`cpu.ts:46-58`) saturates only when the source is f32 (`saturate`, `cpu.ts:41-44`), and wraps int to int. This matches WGSL: float to int saturates with NaN as 0, int to int wraps.
- Rust: `as_kind` (`nodes/cpu.rs:51-57`) uses Rust `as` casts. For I32 and U32, `as` saturates, including from an integer value outside the range. Int to int out of range therefore saturates instead of wrapping. `wrap_int` (`nodes/cpu.rs:43-48`) is only used for arithmetic. `coerce` (`nodes/cpu.rs:68-75`) and `stored_value` (`nodes/cpu.rs:61-66`) call `as_kind` without knowing the source kind.
- Verdict: TS is correct for int to int. Rust is correct for float to int. The Rust port needs to pass the source kind to `as_kind` and wrap integers when the source is an integer.

### 3.11 `scalar_number_of` (`node_data.rs:462-470`)

- Rust clamps integer kinds and maps non-finite to 0. TS has no equivalent helper. TS literal emission for integers goes through `Math.trunc`/`|0` (see 3.10). Not a conflict, but the Rust helper is the better choice; see section 4.

### 3.12 Enum document lookups

- TS `EnumDocument` has `nodesById` and `edgesByTarget` maps (`enums/analysis.ts:44-54`, O(1)).
- Rust `EnumDocument` takes slices and `node()`/`feed()` do linear `iter().find` (`enums.rs:73-81`). `live_edges` and `group_constants` call these per edge or per handle, so the cost is O(edges x nodes).
- Verdict: same answers, TS faster. Build indexes in Rust.

### 3.13 Resolver invalidation granularity

- TS invalidates only what is downstream (see section 2).
- Rust clears everything on each edit (`resolver.rs:83-89`, called from `graph/model.rs:113, 147, 187, 233`, and others). Results are right, but each edit recomputes all types.
- Verdict: TS is the better design for performance. Port `invalidate`.

### 3.14 Zone input's paired output lookup

- TS: `resolveZoneNodeTypes` looks up the paired output only in the same document (`resolver.ts:146-147`).
- Rust: uses `project.resolve_node` across all documents (`resolver.rs:241`).
- Verdict: same answer while node ids are unique across the project. Rust matches the rest of its lookups. Neither is wrong.

### 3.15 Other small differences

- `Handle.viewer`: TS accepts only `true` (`schema.ts:79-83`); Rust accepts `true` or `false` (`node_data.rs:296-298`). TS is stricter.
- `EnumVariant.types` and `TypeOwner.types` in TS are typed `WgslType[]`; Rust uses `WgslType` for both, so `texture` is accepted (see 3.2).
- `TypeResolver` cache: TS keys by bindings identity plus `bindingsKey` (`resolver.ts:432-457`). Rust keys by `bindings_key` string only (`resolver.rs:43-50, 97-104`). Same results.
- `groupConstants` for a linked handle: TS returns `constantAt` as is and skips when undefined (`usage.ts:27-30`). Rust matches (`enums.rs:377-383`). For an unlinked compiled non-enum: TS `Math.trunc(Number(...))` can yield `NaN`, which is then stored (`usage.ts:31-34`). Rust has no NaN (`enums.rs:389`). Rust is safer.
- `knownEnum`: TS reads the constant as a raw number and runs it through `enumValue` (`controls.ts:82-83`). Rust wraps the constant in `InputValue` first (`nodes/builders.rs:14`). Same result.
- `TypeResolver.resolve` memo: Rust returns `Arc<ResolvedNodeTypes>` (`resolver.rs:107-132`), so cache hits cost no clone. TS returns the object. Rust is better here; see section 4.

---

## 4. Rust better (keep)

- **`scalar_number_of`** (`node_data.rs:462-470`): one helper for literal emission that clamps i32/u32 to range, maps NaN and infinities to 0, and treats bool as `!= 0`. TS has no equivalent; Rust is more accurate. Keep it and use it for CPU conversion too.
- **`WgslType` as one macro-generated enum** (`values.rs:41-98`): one table gives the serde name, kind, component count and `ALL`, so the TS duplication (`WGSL_TYPES`, `TYPE_INFO`, `WGSL_COMPONENTS`, `WGSL_DEFAULTS`) collapses. Keep the table; split the value and socket types (see 3.2).
- **`ScalarKind` derives `Ord`** (`values.rs:11-18`): `join_types` takes the wider kind with `max` (`values.rs:287-291`). Cleaner than TS `KIND_RANK`.
- **`fit_type` by sorted width** (`values.rs:293-317`): same results as TS `fitType`, shorter.
- **`convert_var` with `make_type` and `WgslType::wgsl_name`** (`values.rs:244-285`): same output as TS `convertVar`; the test cases in `values.rs:355-363` match `values.test.ts`.
- **`Handle<T>` generic struct** (`node_data.rs:265-325`): one struct for custom sockets, group sockets and zone items, with aliases `HandleDef`, `GroupHandleDef`, `ZoneItem`. Replaces TS intersections and `Omit<...>` (`descriptors.ts:89-110`). Cleaner.
- **`NodeData::with_values` / `with_defaults` helpers** (`node_data.rs:408-449`): explicit per-field merge. Fix the label issue (3.6) and keep the structure.
- **`ResolvedNodeTypes::output_handle_type`** and **`Arc` caching** (`resolver.rs:35-40, 107-132`): cache hits do not allocate.
- **`fit_variants` and the enum helpers** (`enums.rs:172-356`): near one-to-one with TS, with clear `Option` handling where TS used `undefined`.
- **`next_variant_value` with `saturating_add`** (`enums.rs:39-47`): TS `Math.max(max, v.value + 1)` has no overflow guard; Rust does.
- **`EnumVariant.value: i64`** (`node_data.rs:147-149`): matches integer compile semantics (see 3.8).
- **Frame link validation with a reason** (`frame/analysis.rs`, `link`): `FrameLink::Invalid` carries the reason (`FRAME_VALUE_REQUIRED`). TS only rejects inert inputs (`graph/model.ts:474-478`). Keep the Rust version.
- **`output_node_of` fallback** (`graph/document.rs:254-259`): same fallback as TS `innerType` (`resolver.ts:196-203`).

---

## 5. Rust-only / obsolete

- **`NodeData.extra` catch-all** (`node_data.rs:404-405`) and `frame_tint` / `frame_note` / `set_frame_*` (`graph/frames.rs:124-150`): a workaround for untyped `note` and `tint`. Once they are typed (3.5), remove the catch-all, or keep it only if the port wants forward-compatible unknown keys. Decision needed (see 3.4).
- **`CtxEnv` trait** (`descriptors.rs:317-329`) and `WgslCtx.env: &mut dyn CtxEnv` (`descriptors.rs:280`): plumbing so `WgslCtx` can call back into codegen. In a WASM core this is still needed in some form, but it can be a plain struct of closures or a concrete `Codegen` reference.
- **`Arc<dyn Fn ...>` in `NodeDescriptor`** (`descriptors.rs:449-455, 486-499`): `CpuFn`, `WgslFn`, `ResolveOutputType`, `ResolveOutputs`, `ResolveInputs` are `Arc<dyn Fn + Send + Sync>`. The `Send + Sync` bound is for native threads. A single-threaded WASM core does not need it.
- **`Mutex` in `TypeResolver`** (`resolver.rs:73-89`): the cache uses `std::sync::Mutex` with poison recovery. The core is single-threaded in WASM, so `RefCell` (or `&mut self`) is enough. Tied to native/GPUI threading.
- **`CpuInputs` trait** (`descriptors.rs:409-418`) with a `dyn` reference in `CpuCtx` (`descriptors.rs:420-429`): plumbing for the evaluator. Replace with a concrete evaluator type when porting.
- **`Debug` impl by hand** (`descriptors.rs:644-654`): dev only.
- **`TypeSet` struct with `&'static` slices** (`values.rs:129-134`): fine as data, but `TYPE_SETS` labels are UI text, not core; consider moving to the UI side.
- **`NodeSetting` with `&'static str` keys and labels** (`descriptors.rs:205-236`): fine for static catalogues; TS allows dynamic settings. Keep if all settings stay static.
- **`ColorWidgetMode.space: String`** (`graph/document.rs:39-42`) and **`GroupWidget` in `graph/document.rs:48-54`**: GroupWidget belongs to the graph crate; the typed `ColorMode` should replace `space: String` (see section 2).
- No GPUI-specific types were found in the type or enum files.

---

## 6. Porting notes

1. **Dynamic typing and `undefined`**. TS uses `undefined` for "no type" (inferred handles, unset variant types, unset node data). `boundType` returns `undefined` for inferred types (`descriptors.ts:124-134`), `enumValue` uses `NaN` for missing values (`controls.ts:57-59`), and `??` chains supply fallbacks throughout `resolver.ts`. Make each "absent" explicit in Rust and write the fallback order out once. Sections 3.1, 3.6 and 3.7 are the places this bites.
2. **Recursion in resolution**. `TypeResolver.resolveNodeTypes` recurses through `sourceHandleType` and `resolve` (`resolver.rs:107-132, 331-339`). TS avoids deep recursion with `visitUpstream` (`graph/upstream.ts:8-30`) before the memoised pass. WASM has a small default stack; a long link chain can overflow. Port the iterative pre-pass, or an explicit work stack. This is the most important porting risk in this area.
3. **Closures inside descriptors**. `resolveOutputType`, `resolveOutputs`, `resolveInputs`, `cpu` and `wgsl` (`descriptors.ts:466-503`) are closures in TS and `Arc<dyn Fn>` in Rust. In a WASM core they need either fn pointers or an enum of node kinds. The `pickableTypes`, `fitVariants` and enum helpers depend only on data and port directly.
4. **Hash and map iteration order**. TS `bindingsKey` sorts entries explicitly (`resolver.ts:59-64`), and Rust uses `BTreeMap` so the order is sorted. Keep sorting in both. TS `invalidate` iterates `definitions` in insertion order (`resolver.ts:554`); the Rust `BTreeMap` order differs. The result is the same unless one node id appears in two documents, but the order should be stated.
5. **JS libraries**. The types area itself does not use elkjs, fflate or uFuzzy. It does depend on valibot through `graph/schema.ts`: `HandleTypeSchema`, `ZoneItemSchema`, `NodeDataSchema` and `InputValueSchema` decide what loads. Port these as serde with explicit checks (picklists, integer ranges, `strictObject`), not as loose serde. Sections 3.1-3.4 are the rules.
6. **Numeric semantics**. Float to int saturates with NaN as 0; int to int wraps; f32 rounding is `Math.fround` in TS and `as f32` in Rust. The CPU contract is written in `descriptors.ts:493-498` and `descriptors.rs:491-497`. See 3.10.
7. **Serialised field names**. `type`, `variantsBy`, `typeOwner`, `enumId`, `pairedOutput`, `maxIterations`, `hideLinks`, `hideUnlinked` are the camelCase keys (`node-data.ts`, `schema.ts`). Rust uses `#[serde(rename_all = "camelCase")]` on the structs that need it (`node_data.rs:172-173, 266-267, 354-355`). Check each field; `enum_id` is serialised as `enumId`, which matches.
8. **Texture rules**. A texture is not a WGSL value; where a value is wanted its colour counts as `vec4f`. TS `valueType` (`values.ts:41-43`) and Rust `value_type` (`values.rs:205-208`) agree. Keep the rule in one place.
9. **Frame values**. `NodeInputDef.frame` (`descriptors.ts:207`) and `Handle` frame-ness are data; the analysis lives in `graph/frame-handles.ts` (TS) and `frame/analysis.rs` (Rust). The group-node frame flag (section 2) is the only missing piece found here.
10. **Schema is the spec**. Where TS and Rust disagree on what loads (sections 3.1-3.4), follow `graph/schema.ts`. Fixtures in `/Volumes/T7WA/GitHub/webgpu-nodes/fixtures` must load in both; the inferred-type shape (3.1) is the first thing to check.
