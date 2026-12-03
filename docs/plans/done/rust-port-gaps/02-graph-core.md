> Record of the Rust port, finished 2026-12. Kept for reference; the code and the AGENTS files are the current source.

# Gap report 02: graph model foundation, saved format, history

Scope: the graph model's foundation, saved format and history. Abbreviations used below:

- **TS** = `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src/graph/`
- **RS** = `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/shader-graph/src/graph/`
- Other paths are given in full.

Read in full: TS `model-base.ts`, `model.ts`, `document.ts`, `schema.ts`, `hydrate.ts`, `validate.ts`, `settings.ts`, `history.ts`, `ids.ts`, `limits.ts`, `commands.ts`, `values.ts`, `structure.ts`, `upstream.ts`, `branches.ts`, `editing.ts` (helpers), `fixtures/scenario.ts`, `fixtures/scenarios.test.ts`, `fixtures/format.ts`, `fixtures/README.md`, `fixtures/schema/README.md`, `fixtures/schema/project.schema.json` (outline and key fields). RS `model.rs`, `document.rs`, `hydrate.rs`, `validate.rs`, `settings.rs`, `history.rs`, `limits.rs`, `mod.rs`.

Read by signature and targeted grep only (not line by line): TS `model-edits.ts`, `model-groups.ts`, `model-zones.ts`, `model-custom.ts`, `model-frames.ts`, `model-preview.ts`, `model-assets.ts`; RS `model_edits.rs`, `model_groups.rs`, `model_zones.rs`, `model_custom.rs`, `model_frames.rs`, `model_preview.rs`, `model_assets.rs`, `model_textures.rs`, `model_interface.rs`, `import_groups.rs`, `catalog.rs` (add-menu helpers, outside `graph/`), `types/resolver.rs`, `library.rs`, `layout/branches.rs`. The per-command behaviour in those files still needs a line-by-line pass by whoever owns them.

Line numbers refer to the files as they stand at the time of writing.

---

## 1. Mapping

| TS file (`graph/`)                                                                                                                 | Rust file(s)                                                                                                                                                                                                                                          | Notes                                                                                                         |
| ---------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------- |
| `model-base.ts` (1124 lines)                                                                                                       | `model.rs` (queries, paths, types, lookups), `model_textures.rs`, `types/resolver.rs`                                                                                                                                                                 | TS per-path type caches (`typesAt`, `refreshViewTypes`) have no RS counterpart. RS resolves on demand.        |
| `model.ts` (927)                                                                                                                   | `model.rs` (edits, history, connections, layout), `catalog.rs` (add menu: `connectableEntries`, `entryHandleFor`, `addMenuEntryConnected`)                                                                                                            |                                                                                                               |
| `model-edits.ts`, `model-groups.ts`, `model-zones.ts`, `model-custom.ts`, `model-frames.ts`, `model-preview.ts`, `model-assets.ts` | `model_edits.rs`, `model_groups.rs`, `model_zones.rs`, `model_custom.rs`, `model_frames.rs`, `model_preview.rs`, `model_assets.rs`, `model_textures.rs`, `model_interface.rs`, `import_groups.rs`                                                     | Mixins in TS. Each is a separate `impl GraphModel` in RS.                                                     |
| `document.ts`                                                                                                                      | `document.rs`                                                                                                                                                                                                                                         |                                                                                                               |
| `schema.ts` (valibot)                                                                                                              | No RS equivalent. Serde derives in `document.rs`, `types/node_data.rs`, `settings.rs`, plus the checks in `validate.rs` (`Schema`)                                                                                                                    | The JSON Schema in `fixtures/schema/project.schema.json` is the spec to check against.                        |
| `hydrate.ts`                                                                                                                       | `hydrate.rs` (`normalise_project` only). Hydration (indexes) is `GraphProject::reindex` in `document.rs:349-360`                                                                                                                                      | RS has no `resolveDescriptor` in hydrate (lives in `nodes/`).                                                 |
| `validate.ts`                                                                                                                      | `validate.rs`                                                                                                                                                                                                                                         |                                                                                                               |
| `settings.ts`                                                                                                                      | `settings.rs`                                                                                                                                                                                                                                         |                                                                                                               |
| `history.ts`                                                                                                                       | `history.rs`                                                                                                                                                                                                                                          |                                                                                                               |
| `ids.ts`                                                                                                                           | `document.rs:11-14` (`new_id`, uuid v4 only)                                                                                                                                                                                                          | No id source injection.                                                                                       |
| `limits.ts`                                                                                                                        | `limits.rs`                                                                                                                                                                                                                                           | `MAX_PASS_ITERATIONS` missing.                                                                                |
| `commands.ts`                                                                                                                      | none                                                                                                                                                                                                                                                  | No command enum, no JSON dispatch.                                                                            |
| `values.ts`                                                                                                                        | `types/node_data.rs:111` (`with_component`)                                                                                                                                                                                                           | Partial.                                                                                                      |
| `structure.ts`                                                                                                                     | none                                                                                                                                                                                                                                                  | Structural keys for memoisation. RS comment at `structure.ts:18` says the port should use a revision counter. |
| `upstream.ts`                                                                                                                      | none                                                                                                                                                                                                                                                  | Iterative pre-visit. RS recurses (see section 6).                                                             |
| `branches.ts`                                                                                                                      | `layout/branches.rs` (`reroute_branches`)                                                                                                                                                                                                             | Outside `graph/`.                                                                                             |
| `editing.ts` (helpers `stableStringify`, `groupRefsOf`, `cloneSubgraph`)                                                           | `model.rs` (`clone_subgraph`), `document.rs` (`group_refs`)                                                                                                                                                                                           | Serde's BTreeMap replaces `stableStringify`.                                                                  |
| (none)                                                                                                                             | `document.rs:262-271` (`serialize_user_definitions`), `document.rs:275-290` (`GraphProject` with `extra` flatten), `model.rs` gesture API (`edit_gesture`, `end_gesture`, `batched`), `model.rs` `path_to_definition`, `saved_marker`/`mark_saved_as` | Rust-only additions.                                                                                          |

---

## 2. Missing in Rust

Each item is a TS concept absent in RS. Ordered roughly by how much it matters for the port.

### 2.1 Command surface (most important)

- **No command enum or JSON dispatch.** TS `commands.ts:8-108` lists 108 command kinds, with `applyCommand` at `commands.ts:139-145` and the `Command` type at `commands.ts:128`. RS has no equivalent; callers use methods directly. A WASM boundary needs a serde enum (`#[serde(tag = "kind", content = "args")]`) to match `fixtures/scenario.ts:32-35` (`{kind, args: [...]}`).
- **`GraphModel.apply`** (TS `model.ts:114-116`). Missing.
- **`recordHistory` command** (TS `commands.ts:93`, `model.ts:122-124`). RS has no equivalent: RS records history on every `changed()` (`model.rs:150-158`). See 3.1.
- **Scenario runner and sequential ids.** TS runs scenarios with `new GraphModel(project, {ids: sequentialIds()})` (`fixtures/scenarios.test.ts:32`), checks a save-and-reload round trip (`scenarios.test.ts:35-36`), and checks `undoAll` reaches the start JSON (`fixtures/scenario.ts:241-249`). RS has no runner and no id source, so the 42 scenarios in `fixtures/scenarios/` cannot be run in RS.

### 2.2 Ids

- **Id injection.** TS `ids.ts:1-8` gives `randomIds` and `sequentialIds(prefix)` (`id1`, `id2`…). Injected through the constructor `model.ts:98-104` and `model-base.ts:141`. RS calls `new_id()` (uuid v4) directly in `document.rs:12-14`, `model.rs` (`clone_subgraph`, `connect`), `model_zones.rs:31+`, and `layout/branches.rs`. Nothing is reproducible.
- **Keyed ids.** TS `branches.ts:48-49` calls `newId("reroute/" + key)` and `newId("link/" + key)`, so ids are derived from the branch. RS `layout/branches.rs` takes `FnMut() -> String` (`branches.rs:28`), so the key is lost.

### 2.3 Settings, screen and layout

- **Screen model.** TS `setScreen`, `setAreaEditor`, `setAreaPath`, `graphAreas`, `graphArea`, `activeArea` (`model-base.ts:197-252`, `model-base.ts:226-239`). Multiple graph areas, each with its own path, and `screen` state in `GraphModelState` (`model-base.ts:82-97`). RS has a single `path` (`model.rs:56`). Decide whether GPUI needs per-area paths.
- **Saved layout typed.** TS keeps `layout: Screen` and validates it (`schema.ts:193`, `project.schema.json` `layout.areas` with rect bounds and unique ids). RS keeps `layout` only as raw JSON in `extra` (`document.rs:284-285`) and does not validate it.
- **`settings` always written.** TS `getProjectJson` always writes `settings` (`model.ts:615-620`). RS writes it only after `update_settings` (`settings.rs:99`). A new RS project saves without `settings`.
- **`updateSettings` validates strictly.** TS uses the valibot schema (`model-base.ts:185-190`). RS checks ranges only (`settings.rs:65-73`).

### 2.4 Commands and methods with no RS equivalent

Commands from TS `commands.ts` that are missing on `GraphModel` in RS:

- `setScreen`, `setAreaEditor`, `setAreaPath` (see 2.3).
- `setCurve` (TS `model-base.ts:1102-1104`). No setter in RS.
- `createRepeatZone`, `createSimulationZone` (TS `model-zones.ts:138-147`). RS has one `create_zone(kind, position)` (`model_zones.rs:31`). This is an API shape difference, not a missing feature, but the command names do not exist.
- `moveRenderItem` (TS `model-custom.ts:280-291`). RS `model_textures.rs` has add, remove, rename, format and type, but no move.
- `moveNodes(from, offset)` (TS `model-edits.ts:120-135`). RS has no `move_nodes`. Drags go through `edit_gesture` (`model.rs:177-189`).
- `setColorRamp` (TS `model-custom.ts:156-178`). Not on `GraphModel` in RS. Check `nodes/color_ramp.rs`.
- `selectNodes` (TS `model-edits.ts:108-118`). RS has `set_selected_node_ids` (`model.rs:124-126`), which does the same thing without a command name.
- `loadFromString` (TS `model.ts:625-628`). RS has `GraphProject::from_json` (`validate.rs:590-621`), a constructor rather than a model method, so it does not commit to the model.
- `addMenuEntry`, `addMenuEntryConnected`, `connectableEntries`, `entryHandleFor` (TS `model.ts:693-722`, `model.ts:297-386`, `model.ts:416-463`). Present in RS as `add_entry`, `add_entry_connected`, `connectable_entries`, `entry_handle_for` in `catalog.rs:508-645`, outside `graph/`.
- `freshNodeTypes` (TS `model.ts:389-409`). Present as a private helper in `catalog.rs`, not checked in detail.

Non-command model methods with no RS equivalent:

- `isEdgeInvalid`, `zoneLinkReason` (TS `model-zones.ts:43-50`). RS exposes `ZoneAnalysis::reasons` through `zone_analysis` (`zones.rs:386`), but not as model methods.
- `invalidateTypes(nodeIds)` (TS `model-base.ts:880-905`). Incremental invalidation. RS clears the whole resolver cache on every change (`model.rs:147`).
- `typesAt(path)`, `typeCache`, `viewedPaths`, `computeTypesAt`, `refreshViewTypes`, `bindingsSignature`, `pathBindings` (TS `model-base.ts:285-300`, `model-base.ts:919-1000`). Per-path type caches. RS has `types_of(node, path)` (`model.rs:464-473`), which recomputes the bindings on every call.
- `unavailableLinks(doc, path)` (TS `model-base.ts:911-914`). RS `unavailable_links(doc_ref)` (`model.rs:523-528`) takes no path and always uses the active path.
- `updateNodeData(..., {retype})` (TS `model-base.ts:1046-1052`). RS `update_node_data` always re-resolves (`model.rs:629-643`), so scrubbing a number re-types the whole project. TS skips re-typing for inert edits (`setInputValue` passes `retype: false`, `model-base.ts:1064`).
- `inertInput` predicate and `passAnalysis` memo key (TS `model.ts:473-478`, `model.ts:487-506`). No inert-input concept in RS `graph/`.
- `frameValueAnalysis` (TS `model.ts:514-520`). RS has no cached model-level frame-value analysis; frame values are computed inside codegen (`generate_hoisted`, `model.rs:1203-1208`).
- `frameAnalysis` memo (TS `model-base.ts:512-534`). RS `frame_analysis` recomputes every call (`model_frames.rs:12-14`).
- `passAnalysis` memo (TS `model.ts:487-506`). RS `pass_analysis` builds a new `PassAnalysis` on every call (`model_textures.rs:18-23`).
- `zoneAnalysis` memo (TS `model-base.ts:475-491`, keyed on `zoneStructure`/`edgesStructure`/option sets). RS `zone_analysis` recomputes every call (`model.rs:531-533`).
- `nodesStructure`, `edgesStructure`, `sameStructure`, `sameData`, `sameEdges` (TS `structure.ts:21-125`). RS has no equivalent.
- `documentOf` home cache (TS `model-base.ts:370-395`). RS uses a project-wide index rebuilt on every change (`document.rs:349-360`), which is O(total nodes) per edit.
- `parentDocument` (TS `model-base.ts:645-655`). Not found in RS `graph/`.
- `resolveNodeLabels(nodeId)` (TS `model-groups.ts:1013-1035`). Not found in RS.
- `isLabelAvailable(label, excludeRef)` (TS `model-groups.ts:899-920`). Not a named function in RS. `set_group_label` (`model_groups.rs:461-476`) checks the label inline.
- `outdatedLibraryVersion` returns `{label, archived}` (TS `model-base.ts:775-781`). RS `outdated_library_label` (`model_groups.rs:562`) returns only the label.
- `commitProject`, `fetchArchivedVersions`, `loadArchivedVersion` (TS `model.ts:572-594`, `model-base.ts:747-768`). The fetch path is disabled in TS (`library/index.ts:80`, `ARCHIVED_VERSIONS_ENABLED = false`). RS has the dormant table `OLDER_SOURCES` (`library.rs:208`, used at `library.rs:310`).
- `libraryTypes(ref, compute)` memo (TS `model-base.ts:113-125`). RS has no per-library-version type memo.
- `measuredGeometry` (TS `model.ts:826-831`). RS has the same hook as `options.measure` (`model.rs:1244-1249`), which is fine.
- `layoutProject` runs documents in parallel (TS `model.ts:843-849`). RS is sequential (`model.rs:1272-1278`). Not a semantic gap.
- `visitUpstream` (TS `upstream.ts:8-30`). No RS equivalent. See section 6.

### 2.5 Validation and load rules in TS that RS lacks

Schema-level (TS `schema.ts`, valibot; see `fixtures/schema/README.md`):

- **Node `data` closed.** TS `NodeDataSchema` is `strictObject` (`schema.ts:127-156`), so unknown keys are rejected. RS `NodeData` has `#[serde(flatten)] extra` (`types/node_data.rs:404-405`), so unknown keys are accepted. The fixture README says the Rust port must use `deny_unknown_fields`. Note `note` and `tint` are in TS `schema.ts:150-151` as typed fields; RS keeps them in `extra` (`node_data.rs:351-353`).
- **`tint` validated.** TS `schema.ts:151`, `picklist(FRAME_TINTS)`. RS does not check `tint` at all (`validate.rs` has no `tint` check).
- **Ramp stop ids.** TS `schema.ts:101-104` and `ramp/ramp.ts:72-74` (`isRampStopId`, `^stop-\d{1,9}$`) with uniqueness. RS `validate.rs:238-249` checks id length and uniqueness only. `is_ramp_stop_id` exists in `nodes/color_ramp.rs:18` but is not used by validation.
- **Pass repeat cap.** TS `limits.ts:11-12` (`MAX_PASS_ITERATIONS = 4096`), used by `zones/descriptors.ts:156-162` (`zoneMaxIterations`). RS has no such constant (`limits.rs`). `set_zone_max_iterations` (`model_zones.rs:343-355`) caps only at `MAX_ITERATIONS`.
- **`maxIterations` and `setZoneMaxIterations` clamp.** TS `zones/descriptors.ts:162-166` (`clampIterations`: non-finite falls back to the default, truncates, clamps to 0..`MAX_ITERATIONS`). RS clamps with `max.min(MAX_ITERATIONS)` (`model_zones.rs:354`) only. Harmless for `u32`, but the default fallback is missing.
- **Group `locked` required.** TS `GroupSchema` requires `locked` (`schema.ts:34-37`). RS `GroupRef.locked` defaults to false (`document.rs:68-70`).
- **Node `data` required.** TS `GraphDocumentNodeSchema` requires `data` (`schema.ts:158-165`; JSON Schema `required` for nodes is `id, type, data, position`). RS `GraphNode.data` has `#[serde(default)]` (`document.rs:84-85`).
- **`viewer` literal.** TS `GroupHandleSchema.viewer` is `literal(true)` (`schema.ts:79-83`). RS `Handle.viewer: Option<bool>` (`node_data.rs:298`) accepts `false`.
- **Settings strictness.** TS `ProjectSettingsSchema` is validated on load, and an invalid `settings` fails the whole file (`schema.ts:192`, `settings.ts:19-33`). RS silently falls back to defaults on invalid settings (`settings.rs:76-88`).
- **Layout validation.** TS `ScreenSchema` (`schema.ts:11,193`; JSON Schema `layout.areas`: `right > left`, `bottom > top`, unique area ids, `maxItems` 1024). RS has nothing.
- **Viewport zoom.** Covered in RS (`validate.rs:316-324`). Not missing.
- **Number precision and integers.** TS `FiniteSchema` for coordinates (`limits.ts:34`). RS `Point` and `Viewport` are `f32` (`document.rs:16-34`), which loses precision on round trip for large or precise coordinates. `CanvasSettings.width`/`height` are `u32` (`settings.rs:25-26`), so `1920.0` is rejected by RS and accepted by TS (valibot `integer()` on the JS number 1920).
- **String lengths in UTF-16.** TS `maxLength` counts UTF-16 units (JS `.length`) (`limits.ts:36-38`, `schema.ts:148`). RS counts UTF-8 bytes (`validate.rs:98-105`). The fixture README (`fixtures/schema/README.md`, bullet 2 of "Rules") says Rust should count UTF-16 units. Affects `id`, `label`, `note`, `code`, `settings` values and file size (`validate.ts:220` uses `text.length`; `validate.rs:591` uses bytes).
- **Assets.** Covered in other areas; RS has `asset.is_valid()` (`validate.rs:350`).

Graph-level (TS `validate.ts`):

- **Missing definitions accepted.** TS `referenceIssues` (`validate.ts:162-179`) does not check that a group node's `definitionRef` exists. `buildGroupDescriptor` warns and falls back (`nodes/groups.ts:117-123`). RS rejects with `MissingDefinition` (`validate.rs:547-563`). Different. See 3.5.
- **Unknown library version accepted.** TS has no equivalent. RS rejects with `UnknownLibraryVersion` (`validate.rs:551-557`). See 3.5.
- **Node id shadowing accepted.** TS `documentOf` takes the first document that has the node (`model-base.ts:380-395`). It does not reject the same id in two definitions. RS rejects (`validate.rs:489-511`). See 3.5.
- **Sockets.** TS `CustomSocketsSchema` (`schema.ts:118-125`) checks WGSL names and label uniqueness. RS `has_valid_socket_names` (`nodes/custom.rs:87-96`) matches.
- **Duplicate variant values.** Not in TS. RS rejects them (`validate.rs:122-135`). Stricter than TS. See 4.

Load pipeline and errors:

- **`LoadError` kinds.** TS has `too-large` with a `what` field, `not-a-bundle`, `missing-json`, `invalid-json`, `invalid-schema` (with `issues: string[]`), `invalid-graph`, `failed` (`validate.ts:32-39`), and `describeLoadError` (`validate.ts:44-61`). RS has `TooLarge`, `InvalidJson`, `InvalidSchema(String)`, `InvalidGraph` (`validate.rs:70-81`). Missing: `not-a-bundle`, `missing-json`, `failed`, and the structured issue list.
- **Load does not normalise through a validated type.** TS `validateProject` returns a `ValidatedProject` brand (`validate.ts:63-66`, `205-216`), so nothing unvalidated reaches the model. RS `GraphModel::new` and `set_project` take a `GraphProject` that is not validated (`model.rs:74-79`, `107-118`).

### 2.6 Document and project shape

- **`GraphProject` root keys.** TS `GraphProjectSchema` (`schema.ts:187-195`) strips unknown top-level keys (valibot `v.object`). RS preserves unknown top-level keys in `extra` (`document.rs:284-285`).
- **`assets` always written.** TS `getProjectJson` always writes `assets` (`model.ts:615-620`). RS skips it when empty (`document.rs:281-282`).
- **Empty project.** TS `emptyProject()` is a root with no nodes (`model-base.ts:104-106`). RS `GraphProject::default()` adds a `frag-output` node at (400, 0) (`document.rs:315-331`).
- **`widget`.** Both keep it out of saved files (TS `document.ts:126-127`; RS `document.rs:204-206`). No difference.
- **`deletable`, `selected`, `width`, `height` on nodes.** TS `GraphNode` UI fields (`document.ts:83-101`). RS has none of them. Same saved output, no difference.

### 2.7 History and save state

- **Undo/redo keeps cameras and screen.** TS `restoreSnapshot` keeps each document's viewport (`model.ts:149-155`) and the panels (`keepScreen: true`, `model.ts:152`). RS `restore` takes the whole project from the snapshot (`model.rs:226-243`), so undo moves the camera back.
- **Undo revalidates and normalises.** TS `restoreSnapshot` parses with `GraphProjectSchema` (`model.ts:143-146`) and replaces the current state with the normalised content (`model.ts:157-159`). RS `restore` deserialises only (`model.rs:226-229`).
- **Content snapshot excludes non-content.** TS `contentSnapshot` excludes the standard library, cameras and panels (`model.ts:170-177`). RS `snapshot_of` serialises the whole project (`model.rs:128-130`), including `viewport` (`document.rs:192-193`) and `extra` (settings, layout).
- **Undo clears selection.** TS `restoreSnapshot` sets `selectedNodeIds = []` (`model.ts:156`). RS keeps the selected ids that still exist (`model.rs:235-241`).
- **`enterGroup` clears selection.** TS `enterGroup` sets `selectedNodeIds = []` (`model-base.ts:658-666`). RS `enter_group` does not (`model.rs:307-311`).
- **`updateSettings` is not history.** TS `updateSettings` does not record history (`model-base.ts:185-190`). RS `update_settings` calls `changed()` (`settings.rs:102`), which records a step.

### 2.8 Connection rules

- **Cycle check in `connect`.** TS `connect` refuses a cycle (`model.ts:264-266`). RS `connect` does not (`model.rs:1151-1183`). Only `is_valid_connection`/`try_connect` (`model.rs:1186-1188`) check it. A public `connect` in RS can create a cycle.
- **Texture rule for new zone items.** TS `isValidConnection` rejects a texture dropped on a zone's new-item handle unless the zone keeps textures (`model.ts:218-230`, via `keepsTextures`). RS `is_valid_connection` (`model.rs:1090-1117`) has no such check. `keeps_textures` is used only by `carries_item` (`zones.rs:110-116`).
- **Texture typed on creation.** TS `connectNewZoneItem` creates the item with its texture type (`model-zones.ts:384-386`, `addZoneItem(zoneId, isTexture(type) ? type : null, label)`) and does not pick a type for textures (`model-zones.ts:390`). RS always creates an inferred item (`model_zones.rs:369-371`) and calls `pick_item_type(Some(ty))` unconditionally (`model_zones.rs:378`). `pick_item_type` (`model_zones.rs:324-340`) writes the type into the zone input's `types` map. Check that this matches TS for textures.
- **No-zone new-item drop.** TS `connectNewZoneItem` returns `true` when the zone is not found (`model-zones.ts:372-373`, `if (!zoneId) return true`). RS returns `false` (`model_zones.rs:364-366`). Also a no-item result: TS returns `true` (`model-zones.ts:389`), RS returns `false` (`model_zones.rs:378`-ish). See 3.
- **Locked graphs.** TS `connect` has no lock check (`model.ts:256-286`). RS `connect` checks `is_locked` (`model.rs:1152`). See 4.
- **Dropped node on locked doc.** TS `addNode` returns undefined when locked (`model.ts:639`). RS `add_node_with` does too (`model.rs:786`).

### 2.9 Analysis helpers and performance structures

- **`compute types for a document with bindings`.** RS `TypeResolver::resolve` caches by node id and bindings key (`types/resolver.rs:107-133`), which is a reasonable equivalent of `typesAt`. The gap is per-path maps, not the memo itself.
- **Clone sharing the resolver.** RS `GraphModel` derives `Clone` (`model.rs:52`) with `resolver: Arc<TypeResolver>` (`model.rs:55`). Two cloned models share one cache keyed by node id only (`types/resolver.rs:95-105`). Querying a clone that has a different project fills the cache with the clone's types, and the original then reads them. This is a bug, not just a gap; see 3.6.

---

## 3. Different behaviour

Each item says which side looks more correct. "TS" and "RS" refer to the two codebases.

### 3.1 History granularity (both have history; the model differs)

- **TS:** commands do not record history. The front end calls `recordHistory` after a debounced change (`fixtures/scenario.ts:12-16`, `model.ts:122-124`). `undo` and `redo` call `recordHistory` first (`model.ts:126-137`) so a pending change is the step undone. Scenarios assert that undoing everything reaches the start JSON (`fixtures/scenario.ts:240-249`).
- **RS:** every `changed()` records a step (`model.rs:150-158`) unless inside `batched` (`model.rs:163-172`) or a gesture (`model.rs:177-198`). Gestures collapse into one step (`model.rs:177-189`, `end_gesture`). This is cheaper to call from WASM and avoids a missed step, but it means a single command is always one step.
- **Which is more correct:** TS is the spec for parity. RS's gesture design is better engineering (no front-end debounce to get right), so keep it, but add a `record_history` command that does what TS's does (`model.rs` `changed` would then need a "pending" mode), or document that scenarios with `recordHistory` lines are no-ops in RS.

### 3.2 Undo keeps the camera (TS) or reverts it (RS)

- **TS:** cameras and panels survive undo (`model.ts:149-155`, `model.ts:152`). **More correct.** Undo should not move the user's view.
- **RS:** the snapshot includes `viewport` (`document.rs:192-193`), so undo restores an older camera.

### 3.3 What a snapshot contains

- **TS:** content only (`model.ts:170-177`). Cameras, panels, standard library excluded. **More correct.** Dirty tracking (`hasUnsavedChanges`, `model.ts:183-185`) should ignore cameras.
- **RS:** the whole project, including `extra` (settings, layout) (`model.rs:128-130`). Settings changes are recorded (`settings.rs:102`), which TS does not do in `updateSettings`. A dirty flag could differ. **Prefer TS.**

### 3.4 Restore validation and normalisation

- **TS:** restore revalidates (`model.ts:143-146`) and replaces the current snapshot with its normalised form (`model.ts:157-159`). **More correct.** A restored snapshot without defaults must not be stored as "the state".
- **RS:** `restore` deserialises only (`model.rs:226-229`). Snapshots come from `serde_json` of a valid project, so the risk is low, but normalisation (`hydrate.rs` `normalise_project`) is skipped.

### 3.5 Load-time rules: RS stricter in three places

- **Missing definitions.** TS accepts and warns (`nodes/groups.ts:117-123`). RS rejects (`validate.rs:547-563`). **RS more correct:** a file with a dangling group should not load into a broken state. But this diverges from TS, and the scenario fixtures may depend on TS's behaviour; check before choosing.
- **Unknown library version.** TS has no check. RS rejects (`validate.rs:551-557`). **RS more correct** in principle; the library ref format is `id@version` in TS (`library/version.ts:8-13`) and `@` in RS (`library.rs:208-226`).
- **Node id in two definitions.** TS silently shadows (`model-base.ts:380-395`). RS rejects (`validate.rs:489-511`). **RS more correct:** `documentOf` in TS returns whichever document it finds first, so edits can land in the wrong definition.
- **Duplicate variant values.** TS accepts. RS rejects (`validate.rs:122-135`). **RS more correct:** duplicate values make an enum ambiguous.

### 3.6 Caching and cloning bugs

- **RS `Clone` shares the type cache.** `GraphModel` is `#[derive(Clone)]` (`model.rs:52`), and `resolver: Arc<TypeResolver>` (`model.rs:55`) is shared between clones. **RS wrong.** Fix by giving each model its own resolver, or by keying the cache on project identity. Callers that clone a model for a what-if edit would get stale types.
- **RS `undo` edge case.** `History::undo` pops `previous` and then calls `self.current.replace(...)?` (`history.rs:85-90`). If `current` were `None` the popped entry is lost. Not reachable after `reset`, so low severity.
- **RS `enter_group` keeps selection.** The selected ids from the parent document stay selected in the child (`model.rs:307-311`). **TS more correct** (`model-base.ts:664`).

### 3.7 Locked subgraphs

- **TS:** `isLockedAt` checks only each group node's `group.locked` (`model-base.ts:601-607`). `GraphDocument.locked` is documented as "whether instances of this group are locked (non-editable) by default" (`document.ts:20-22`), which is a default for new instances, not a lock on the subgraph.
- **RS:** `is_locked_at` also returns true when the definition's own `locked` is set (`model.rs:386-392`). Editing inside an unlocked instance of a locked-by-default definition is blocked in RS, allowed in TS.
- **Which is more correct:** TS, by its own doc comment. Check the library's uses (`registerLibraryEntry` sets `def.locked = true`, `model-base.ts:697-706`) before changing RS.

### 3.8 Connections

- **Cycle check on `connect`.** TS refuses (`model.ts:264-266`). RS's public `connect` does not (`model.rs:1151-1183`). **TS more correct.**
- **Lock on `connect`.** TS does not check locks (`model.ts:256-286`). RS does (`model.rs:1152`). **RS more correct** for a headless model, but it diverges from TS. Pick one, and document it.
- **New-item drop results.** TS returns `true` when a new-item connection is handled, even if there was nothing to do (`model-zones.ts:372-373`, `389`). RS returns `false` (`model_zones.rs:364-366`, `378`). Both are defensible; TS's `true` means "the drop was consumed". Adopt TS, because `connect` returning `false` would make a caller retry it as an ordinary link.
- **Texture into a new item.** TS rejects a texture dropped on a non-texture zone's new-item handle (`model.ts:218-230`). RS accepts it at the connection check and relies on zone analysis. **TS more correct** (explicit rule); RS is missing it.

### 3.9 Saved JSON shape

- **Keys and order.** TS writes `settings`, `layout` and `assets` always (`model.ts:615-620`). RS writes `assets` only when non-empty (`document.rs:281-282`) and `settings` and `layout` only when present (raw in `extra`). Object key order: TS uses insertion order; RS uses `BTreeMap` (sorted) for `definitions` (`document.rs:280`) and node `data` maps (`node_data.rs:361-366`).
- **Indentation.** TS uses tabs (`model.ts:621`); RS uses two spaces (`validate.rs:625`). No semantic difference; byte-for-byte comparisons of saved files will differ.
- **Positions and viewports.** TS f64; RS f32 (`document.rs:16-34`). **TS more correct:** f32 silently changes stored values on save (e.g. `1234.5678` becomes `1234.5677`-ish). Make RS use f64 for positions and viewports.

### 3.10 Ids

- **TS:** injectable, deterministic in tests (`ids.ts:4-8`). **More correct for the port's tests.**
- **RS:** global uuid (`document.rs:12-14`). Not reproducible.

### 3.11 Limits and measurement

- **String length.** TS counts UTF-16 units (`limits.ts:36-38`, and the fixture README says so). RS counts bytes (`validate.rs:98-105`). **TS (and the fixture README) more correct:** a 1024-character label with non-ASCII characters is accepted by TS and rejected by RS.
- **JSON size.** TS checks `text.length` (`validate.ts:220`); RS checks bytes (`validate.rs:591`). Same argument.
- **Pass cap.** TS `MAX_PASS_ITERATIONS` (`limits.ts:12`). RS missing. **TS more correct.**

### 3.12 Settings fallback

- **TS** rejects a file whose settings are invalid (`schema.ts:192`). **More correct for a file format**: corruption should be visible.
- **RS** falls back to defaults and logs a warning (`settings.rs:76-88`). Friendlier, but hides damage. Prefer TS, or make the fallback an explicit `LoadError`.

### 3.13 Empty project

- **TS** starts with an empty root (`model-base.ts:104-106`).
- **RS** starts with a `frag-output` node (`document.rs:315-331`). **RS is more useful**, but parity with TS fixtures needs the TS default. Scenarios pass their own project, so the choice does not affect them.

### 3.14 Viewport and node fields

- **Viewport zoom** must be above 0 in both (TS `schema.ts:40-41` via JSON Schema `exclusiveMinimum`; RS `validate.rs:316-324`). Same.
- **`note` and `tint`** are typed in TS (`schema.ts:150-151`) and untyped in RS (`node_data.rs:351-353`). Validation of `tint` is missing in RS; see 2.5.

---

## 4. Rust better

Keep these in the port.

1. **Gesture API** (`model.rs:177-198`): `edit_gesture` and `end_gesture` coalesce a drag into one undo step without serialising every move. TS needs the front end to debounce (see 3.1).
2. **Save markers** (`model.rs:260-275`): `saved_marker` and `mark_saved_as` allow an async save to mark the content it actually wrote, rather than whatever is current. TS has no equivalent.
3. **Unique node ids across definitions** (`validate.rs:489-511`): see 3.5.
4. **Duplicate enum values rejected** (`validate.rs:122-135`): see 3.5.
5. **Explicit registry check in `add_node`** (`model.rs:786`): TS's `addNode` accepts any type string (`model.ts:634-646`). RS refuses unknown types.
6. **Defaults merged on add** (`model.rs:789-794`, `add_node_with`): TS `addNode` with partial `data` does not merge defaults (`model.ts:634-646`). RS does.
7. **`path_to_definition`** (`model.rs:339-363`): BFS from root to a definition. TS has no equivalent. Useful for the port's UI.
8. **Lightweight history counts** (`history.rs:36-41`): `counts()` derives from lengths; no extra state to keep in sync.
9. **Typed `GraphIssue`s** (`validate.rs:13-68`): one enum for all load problems, with the definition and node named. TS's `issues` are similar (`validate.ts:17-29`), so this is parity, not a gain.
10. **Parallel documents not needed**: RS's sequential layout is simpler and deterministic (`model.rs:1272-1278`).

---

## 5. Rust-only and obsolete

These are native/GPUI-specific or dropped by TS. Decide per item whether to keep.

1. **Single breadcrumb `path`** (`model.rs:56`) instead of per-area paths. TS has per-area paths for its multi-panel Svelte UI (`model-base.ts:82-97`, `197-252`). GPUI may not need the per-area model, but the saved `layout` then has no meaning.
2. **`FallbackCache`** (`document.rs:292-313`) and `GraphProject.index` (`document.rs:287-288`): derived caches needed because RS queries take `&self`. TS uses WeakMaps (`model-base.ts:371`, `model-base.ts:494`, `model-base.ts:512`). Keep, but the port should use one scheme.
3. **`Mutex` in `TypeResolver`** (`types/resolver.rs:95-105`) and `FallbackCache`. The WASM target is single-threaded, so `RefCell` would do.
4. **`OLDER_SOURCES`** (`library.rs:208`): a static table where TS has an (inactive) fetch path. Keep as the port of `loadArchivedVersion`.
5. **`GroupWidget` in `GraphDocument`** (`document.rs:204-206`, `#[serde(skip)]`) is the same as TS `document.ts:126-127`. Not obsolete.
6. **`Point`/`Viewport` as `f32`** (`document.rs:16-34`) is a GPU/native choice; the saved values should still be f64 (see 3.9).
7. **Retained `layout` in `extra`** (`document.rs:284-285`): keeps TS-saved panel layouts round-tripping while GPUI has no panel model of its own. Keep until the panel model is decided.
8. **`set_project` without hydrate or validate** (`model.rs:107-118`): fine if `from_json` is the only entry point, but the public method invites unvalidated projects.

---

## 6. Porting notes (hard parts)

### 6.1 Dynamic typing

- **`InputValue`** (TS `types`): `number | boolean | {x?, y?, z?, w?}`. RS `InputValue` (`types/node_data.rs`, `#[serde(untagged)]` per fixtures README). Keep the same JSON.
- **Command args** (TS `scenario.ts:32-35`): `args: Json[]` (positional). Rust needs a tagged enum with tuple payloads, or a `serde_json::Value` dispatch table. The enum is cleaner and type-checked.
- **`NodeData` unknown keys**: TS rejects them; RS accepts them. The port needs one answer. Recommendation: `deny_unknown_fields` plus explicit `note` and `tint` fields, as the fixtures README says.
- **Optional vs `null`**: TS uses `undefined` to mean "remove" (`model-base.ts:1115-1124`, `withEntry`). In JSON, absent keys and `null` differ. RS uses `Option`. Keep absent-means-absent.

### 6.2 JS libraries

- **valibot** → serde plus the `Schema` checks in `validate.rs:83-358`. For conformance tests, the `jsonschema` crate can check the files against `fixtures/schema/project.schema.json`. Note that valibot strips unknown keys on `v.object` (`schema.ts:175-195`) and rejects them on `strictObject` (`schema.ts:127`). The JSON Schema uses `additionalProperties: false` on node data only (checked in the schema outline).
- **`crypto.randomUUID`** → `uuid` (`document.rs:12-14`). For WASM it needs the `js` feature of `getrandom`. Ids must come from an injectable source for scenarios (see 2.2).
- **`structuredClone`** (TS `hydrate.ts:83`, `editing.ts:` `remapZonePairing`) → `Clone`. Fine.
- **`console.warn`** (TS `model-base.ts:661`, `nodes/groups.ts:121`) → `log` crate (RS already uses it in `settings.rs:84`).
- **Regex**: TS `isRampStopId` and `isSocketName` use JS regex (`\d` is ASCII only, `ramp/ramp.ts:73`). Rust `regex` `\d` is Unicode by default. Use `[0-9]`.

### 6.3 Identity-keyed memoisation

- TS memoises on object identity: `WeakMap` by document (`model-base.ts:371`, `model-base.ts:494-503`, `model-base.ts:512-515`), `passCache` by array identity (`model.ts:480-506`), and `structure.ts` by node-array identity with content comparison (`structure.ts:21-27`). The `structure.ts:18` comment already says the Rust port should bump a revision counter in the document instead.
- Decide on one scheme: a `revision: u64` per document, bumped by the edits that change structure, plus separate counters for types and assets. Then `passAnalysis`, `zoneAnalysis`, `frameAnalysis` and type caches key on revisions, not on comparison.

### 6.4 Hash-order iteration

- **TS `Map`/`Object` order is insertion order.** `project.definitions` (`document.ts:67-68`) is iterated for `documentOf` (first document wins, `model-base.ts:389`), `layoutProject` (`model.ts:843-847`), `rebuildTypeCache` (`model-base.ts:1013`), and the JSON output. Insertion order is `__root__` first, then user definitions, then library entries (`model-base.ts:320`).
- **RS `BTreeMap` is sorted** (`document.rs:280`). Output order changes; any tie-break that depends on definition order changes with it. Document the choice, and put the root first in the JSON if the TS output is to match.
- **RS `HashMap`/`HashSet` iteration is random** in several places: `layout/branches.rs:31,34` (`by_id`, `slot_of`), `validate.rs:363` (`incoming`), `validate.rs:448` (`nodes`), `validate.rs:474` (`ids` from a `HashSet`), `validate.rs:491-492` (`owner`). `layout/branches.rs` looks up its branches through these maps; check that the reroutes it creates are still emitted in edge order, since that order decides node order and therefore layout tie-breaks. The longest-path length is order-independent, but issue lists are not. Use `IndexMap` or sort before iterating when order matters.
- **TS `reroute` branch order** follows the edges' insertion order (`branches.ts:25-38`, a `Map`). Match it.

### 6.5 Recursion

- TS avoids deep recursion in type inference with `visitUpstream` (`upstream.ts:8-30`), which visits dependencies before dependents so a memoised recursive call stays shallow. Chains can be up to `MAX_CHAIN_LENGTH` = 2000 (`limits.ts:17-18`).
- RS recurses through `TypeResolver::infer_handle_type` → `resolve` → `resolve_with` → `Env::resolve_node` (`types/resolver.rs:107-163`), with no pre-visit. A 2000-link chain could overflow the WASM stack, which is smaller than native. Port `visitUpstream` (iterative DFS) or raise the stack, and add a test with a 2000-link chain.
- `longest_path` (`validate.rs:362-399`) is iterative, as in TS (`validate.ts:77-107`). Good.

### 6.6 Floats

- TS numbers are f64. RS `Point` and `Viewport` are f32 (`document.rs:16-34`). Positions round-trip lossily. Use f64 in the model and in serde.
- JSON: `1e999` parses to Infinity in JS and is rejected by valibot's `finite` check (`limits.ts:33-34`, `schema.ts`). serde_json rejects the out-of-range number at parse time (`InvalidJson`), so the outcome is the same but the error kind differs.

### 6.7 Scenario conformance

- The 42 files in `fixtures/scenarios/` are the cheapest parity test. Port the runner: sequential ids, command dispatch by name (`commands.ts`), the save-and-reload check (`scenarios.test.ts:35-36`), and `observe` (`fixtures/scenario.ts:112-144`). The `undoAll` check (`scenario.ts:240-249`) depends on the `recordHistory` decision in 3.1.
- Expectations compare sorted link labels (`scenario.ts:160`) and project-shaped values (`scenario.ts:255-271`). Reuse the same comparison rules.

### 6.8 Serialisation

- Keep `stableStringify`-equivalent behaviour for content comparison (`model.ts:170-177`, `editing.ts:51-57`). BTreeMap gives this for free, provided no `HashMap` is serialised (check `GraphNode`'s types and `Handle` maps).
- Decide whether the saved file should match TS byte for byte (tabs, key order, always-present `settings`/`assets`/`layout`). If it should, change `to_json` (`validate.rs:624-626`) and the skip rules in `document.rs:281-282`.

### 6.9 Limits to add

- `MAX_PASS_ITERATIONS` (`limits.ts:11-12`) and its use in zones (`zones/descriptors.ts:160`).
- UTF-16 length helper for every `maxLength` (`validate.rs:98-105`).
- Ramp stop-id regex (`ramp/ramp.ts:72-74`).
- Layout validation, once `layout` is typed (`schema.ts:193`, `project.schema.json`).

---

## Summary of highest-value items

1. No command surface and no id injection in RS (sections 2.1, 2.2). Blocks the scenario fixtures.
2. History semantics differ (3.1) and undo moves the camera (3.2).
3. `Clone` shares the type cache (3.6). A real bug.
4. Connection rules missing in RS: cycle check in `connect`, texture rule for zone new items (2.8, 3.8).
5. Saved-format gaps: `NodeData` is open in RS and closed in TS, UTF-16 lengths, f32 positions, always-written keys (2.5, 2.6, 3.9).
6. Hash-order iteration in `validate.rs` and `layout/branches.rs` (6.4).
7. Deep recursion in the resolver (6.5).

## Files and verification

- This report: `/private/tmp/claude-501/-Volumes-T7WA-GitHub-webgpu-nodes/e1b1be7d-ee2e-4922-9b66-643d126d2286/scratchpad/diff/02-graph-core.md`
- A schema outline used for checking: `/private/tmp/claude-501/-Volumes-T7WA-GitHub-webgpu-nodes/e1b1be7d-ee2e-4922-9b66-643d126d2286/scratchpad/diff/schema-outline.txt`
- No project files were edited.
