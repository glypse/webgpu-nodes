# 03 Graph editing mixins: TS core vs Rust port

Read-only comparison. TS root: `/Volumes/T7WA/GitHub/webgpu-nodes/packages/core/src`. Rust root: `/Volumes/T7WA/GitHub/webgpu-nodes-gpui/crates/shader-graph/src`. Line numbers are as read on 2026-12-02.

## 1. Mapping

| TS file | Rust file(s) |
|---|---|
| `graph/model-groups.ts` (1667 lines) | `graph/model_groups.rs` (groups, grouping, ungroup, labels, prune, handles, type variables, deep clone); `graph/model_interface.rs` (display, type owner, variants_by, variant offered, compiled, range, `fit_type_owners`) |
| `graph/model-groups.ts` import/export (225-400) | `graph/import_groups.rs` (`export_group`, `import_groups`, `stage_assets`, `stage_definitions`, `read_groups`, `parse_groups`) |
| `graph/editing.ts` (shared helpers: bounds, classify edges, boundary build, rewire, `cloneSubgraph`, `stableStringify`) | `graph/model.rs:1428` `clone_subgraph`; bounds and boundary logic inline in `model_groups.rs` (no `editing` module) |
| `graph/model-zones.ts` (zone items, new-item connections, expandDeletion, createZone) | `graph/model_zones.rs` (zone items, `connect_new_zone_item`, Index Switch cases) |
| `graph/model-custom.ts` (Custom WGSL sockets, Index Switch cases, Color Ramp, Render Texture items) | `graph/model_custom.rs` (Custom WGSL sockets); Index Switch in `model_zones.rs:420`; Color Ramp in `nodes/color_ramp.rs:598`; Render Texture items in `graph/model_textures.rs` |
| `graph/model-edits.ts` (copy, paste, duplicate, select, move, delete, dissolve, reset, toggles, labels, reroute) | `graph/model.rs` 734-1034 (labels, reset, toggles, add/delete/dissolve, copy/paste/duplicate); `graph/model_edits.rs` (`toggle_hidden_links`, `reroute_edges`, `variable_choices`) |
| `graph/model-frames.ts` | `graph/model_frames.rs` |
| `frames/analysis.ts`, `frames/geometry.ts` | `graph/frames.rs` |
| `graph/frame-handles.ts` (`frameHandleIds`, used by `hydrate.ts:49`) | No definition-level equivalent. `frame/analysis.rs:87-130` (`is_frame_value`, `is_frame_input`) answers per path for codegen only |
| `graph/model-preview.ts` | `graph/model_preview.rs` |
| `graph/model-assets.ts` | `graph/model_assets.rs` |
| `graph/model.ts:652-688` (`addAssetNode`, `dropAssets`) | `graph/model_assets.rs:197-239` |
| `assets/assets.ts` (metadata, paths, MIME, `videoTime`) | `assets/asset.rs` |
| `assets/bundle.ts` | `assets/bundle.rs` |
| `editor/src/lib/assets.ts` (`describeAsset`, `AssetFiles`; editor package, not core) | `assets/import.rs` (`describe_asset`, `VideoProbe` trait); `app/src/assets.rs` (not reviewed) |
| `graph/import-groups.test.ts`, `assets/assets.test.ts`, `frames/frames.test.ts`, `graph/model-edits.test.ts`, `graph/model-preview.test.ts`, `graph/unavailable-links.test.ts` | Rust tests in `tests/groups.rs`, `tests/edits.rs`, `tests/frames.rs`, `tests/assets.rs`, `tests/preview.rs`, `tests/frame_values.rs`, `import_groups.rs` (inline), `bundle.rs` and `asset.rs` (inline) |
| `fixtures/scenario.ts`, `fixtures/scenarios.test.ts`, `graph/commands.ts` | none in Rust (see section 6) |

## 2. Missing in Rust

Groups (`model-groups.ts`):
1. `setGroupLabel` availability check: `model-groups.ts:894`, with `isLabelAvailable` at `899-913` (library, registry node labels, other definitions). Rust `set_group_label` (`model_groups.rs:461-477`) only trims and rejects empty. There is no `is_label_available` in Rust.
2. `resolveNodeLabels`: `model-groups.ts:1013-1034` (per-handle labels from source definitions). No function of that name or role in `shader-graph/src`.
3. Definition-internal link drop on retype or removal: `dropUnfitLinks` (`model-groups.ts:1495-1532`) checks the definition's own Group Input/Output links as well as instances (`touches`, lines 1499-1505). Rust `drop_unfit_links_to_instances` (`model_groups.rs:736-773`) only walks instances. Called from `set_handle_type` (`model-groups.ts:1316`, Rust `model_groups.rs:732`) and `setTypeVariable` (`model-groups.ts:1364`, Rust `model_groups.rs:1001`). A retyped group output can leave a dangling internal link.
4. `addFromLibrary` takes `data: NodeData` (`model-groups.ts:763-767`). Rust `add_group_instance` (`model_groups.rs:115`) has no data argument.
5. Archived library versions: `fetchArchivedVersions` (`model-base.ts:747-`, called from `model-groups.ts:292` on import and `model.ts:576` on load) and `loadArchivedVersion`. Rust has no archived-version loading (only `library::outdated_label`, `model_groups.rs:562-565`). An imported or loaded group that uses an old library ref has no archive in Rust.
6. Rollback on failure: `importGroups` try/catch restores definitions, assets and type cache (`model-groups.ts:291-310`). Rust `import_groups` (`import_groups.rs:307-378`) has no failure path to roll back, so there is nothing to mirror, but it also has no archive fetch that could fail.

Zones (`model-zones.ts`, `model-custom.ts`):
7. Passes zones counted and sized like repeat-with-iterations: `createZone` puts `iterations` on the input for every kind except simulation (`model-zones.ts:95-104`). Rust gives `iterations` only to Repeat (`model_zones.rs:43-48`).
8. Passes zone item formats and sizes: `setZoneItemFormat` uses `keepsTextures` (`model-zones.ts:275`, `zones/descriptors.ts:124-126`: simulation and passes). Rust `set_zone_item_format` returns unless Simulation (`model_zones.rs:253-256`). Same for `setZoneItemSize` (`model-zones.ts:295`, Rust `model_zones.rs:279`).
9. Passes zone size inputs live on the output node: `sizeNodeOf` returns output for passes (`zones/descriptors.ts:344-346`), used in `setZoneItems` (`model-zones.ts:190`) and `setZoneItemSize` (`model-zones.ts:296`). Rust always uses `zone.input` (`model_zones.rs:130`, `289-292`).
10. `moveRenderItem`: `model-custom.ts:280-291`. Rust `model_textures.rs` has add, remove, rename, format, type, but no move.
11. Color Ramp is not missing: `setColorRamp` (`model-custom.ts:156-181`) has its Rust counterpart at `nodes/color_ramp.rs:598`, which also drops links only when the stop order changes (`color_ramp.rs:590-594`).
12. `resetNodes` resets `curve`: `model-edits.ts:252`. Rust `reset_nodes` (`model.rs:742-754`) resets values, settings and types only.
13. `resetNodes`, `toggleUnlinkedSockets` lock guard: `model-edits.ts:240` and `264-266`. Rust `reset_nodes` (`model.rs:742`) and `toggle_unlinked_sockets` (`model.rs:756`) have no `is_locked` check. Compare `toggle_hidden_links` (`model_edits.rs:24-27`), which does.
14. `moveNodes(from, offset)`: `model-edits.ts:120-130`. Rust has no equivalent. `drop_nodes` (`model_frames.rs:91-112`) is Rust-only and does positions plus frames in one call, used by the app (`app/src/editor.rs:964`).
15. `selectNodes` as a command: `model-edits.ts:108-117`. Rust only has `set_selected_node_ids` (`model.rs:124`).
16. Not missing (checked): `moveCustomSocket` (TS `model-custom.ts:121-130`, Rust `model_custom.rs:132-146`) and `moveZoneItem` (TS `model-zones.ts:319-329`, Rust `model_zones.rs:307-320`) both exist in Rust.
17. `connectNewZoneItem` with no zone: a difference, not a gap. See section 3.18.
18. `addZoneItem` gate: a difference, not a gap. See section 3.17.

Frames (`frame-handles.ts`):
19. `frameHandleIds` (`frame-handles.ts:35-157`): the definition-level set of group-input handles that reach a frame-needing input (through reroutes, CPU nodes, repeat zones, nested groups), cached on the document and used by `hydrate.ts:49`. Rust has only the per-path analysis in `frame/analysis.rs:87-130`. The cache and the definition-level answer are not mirrored.

Preview (`model-preview.ts`):
20. Viewer outputs are added through `setInterface` (`model-preview.ts:87`). Rust `ensure_viewer` (`model_preview.rs:145-155`) pushes to `def.outputs` directly, skipping whatever `setInterface` does (type fitting, cache). See section 3.

Assets (`model-assets.ts`, `assets/`):
21. `assetUsages` memo (`model-assets.ts:49-70`). Rust recomputes each call (`model_assets.rs:123-136`). Performance only.
22. `videoTime` tolerance: `VIDEO_TIME_TOLERANCE = 0.001` (`assets/assets.ts:131`), applied in `videoTime` at `assets.ts:144-145` (the early return uses `start - tolerance`, and the time is shifted by `+tolerance`). Rust `video_time` (`assets/asset.rs:258-274`) has no tolerance. The TS tests "isn't before the start for a time a hair under it..." and "wraps to the start when a loop's end is a hair away" (`assets/assets.test.ts`) would fail in Rust.
23. Video probing: the TS editor probes with mediabunny, using average packet rate over 600 packets (`editor/src/lib/assets.ts:5-22`). Rust core has only the `VideoProbe` trait (`assets/import.rs:44-55`) and `NoVideos`. No real probe exists in the core port (it may be in `app`, not reviewed).
24. Asset bytes outside the model: TS `AssetFiles` (`editor/src/lib/assets.ts:60-97`) keeps Blobs by id so undo can restore a file, with object URL revoke. Rust counterpart not in shader-graph; `app/src/assets.rs` not reviewed.

Import/export (`model-groups.ts:225-400`):
25. `GroupsFileSchema` (`graph/schema.ts:198-216`) has `assets` and `dependencies` required. Rust `GroupsFile` and `GroupEntry` default them (`import_groups.rs:19-35`, `#[serde(default)]`). Rust accepts files TS refuses. See section 3.
26. Group-entry `label` and `category` are required in TS (schema lines 201-202); Rust `GroupEntry` also requires them (`import_groups.rs:20-27`). Matches. No gap.

Clipboard and deletion (`model-edits.ts`):
27. `pasteNodes` without a position keeps the copied positions: `model-edits.ts:80-85` (offset 0). Rust `paste_nodes` (`model.rs:975-1027`) uses (40, 40) when no position is given (`model.rs:1013`). Different, see section 3.

## 3. Different behaviour

Which side is more correct is given per item.

1. **Group bounds ignore node size in Rust.** TS `computeSelectionBounds` (`editing.ts:96-113`) takes right and bottom from `position + width/height`. Rust `group_selection` (`model_groups.rs:214-219`) takes only node positions (`max` of `position.x`), so the output boundary sits next to the rightmost node's left edge plus the offset, not beyond its right edge. Ungroup centring likewise: TS uses bounds centre and the group node's width/2 (`model-groups.ts:632-636`); Rust uses the mean of inner positions and the group node's position (`model_groups.rs:377-390`). **TS more correct** (visual placement). Scenarios do not check positions.
2. **Group naming.** TS `nextGroupLabel` counts user definitions (`model-groups.ts:873-878`), which can repeat a label after deletion. Rust (`model_groups.rs:55-67`) takes the first free "Group N". **Rust better.**
3. **Deleting a referenced definition.** TS `deleteDefinition` is a no-op while referenced (`model-groups.ts:926-929`), though its doc comment says it deletes instances. Rust `delete_definition` (`model_groups.rs:480-502`) removes the definition and every instance with its links. **TS more correct**: the code protects the user, and the Rust doc comment matches TS's doc, not its code. The Rust behaviour is destructive and silent.
4. **Group label uniqueness.** TS `setGroupLabel` rejects labels in use by the library, node types or other definitions (`model-groups.ts:894`, `899-913`). Rust allows duplicates. **TS more correct.**
5. **Retype leaves internal links in Rust.** See Missing 3. **TS more correct.**
6. **Type variable rename trims.** TS `setTypeVariable` applies `patch.name` unchanged (`model-groups.ts:1338`), even empty, and returns early on `patch.types?.length === 0` (`1341`). Rust trims and ignores empty names (`model_groups.rs:973-975`), and does not return early for empty types (`966`). **Rust better** on names; the early return differs (Rust applies a name change with empty types, TS does not).
7. **Type variable names.** TS `VARIABLE_NAMES` has 12 letters then `T{n+1}` (`model-groups.ts:74`, `1327`). Rust has 27 letters (`model_groups.rs:941`). **Rust better** (fewer fallback names).
8. **Index-switch-style count guard.** TS `setIndexSwitchCases` returns early when the count is unchanged (`model-custom.ts:137`). Rust (`model_zones.rs:420-446`) always writes. Harmless; **TS marginally cleaner**.
9. **`moveCustomSocket` at the ends.** TS clamps the target (`model-custom.ts:127`), Rust returns without moving (`model_custom.rs:139-145`). Both leave the socket where it is at either end, so behaviour is the same. Not a difference.
10. **`pasteNodes` / `duplicateNodes` placement.** TS pastes at the copied positions when no position is given (`model-edits.ts:80-85`, `duplicateNodes` at `102-105`). Rust pastes at (40, 40) (`model.rs:1013`), and its own doc comment on `paste_nodes` (`model.rs:969-972`) says "where it was copied from by default", which the code contradicts. **Rust code and doc disagree; TS is the stated contract.** The scenario `duplicate-keeps-inner-links` does not check positions.
11. **`resetNodes` lock and curve.** TS refuses while locked (`model-edits.ts:240`) and resets `curve` (`252`). Rust does neither (`model.rs:742-754`). **TS more correct.**
12. **`setNodeLabel` default.** TS stores no label when the trimmed text equals the default (`model-edits.ts:302`). Rust stores any trimmed non-empty text (`model.rs:734-738`), so a label equal to the default persists. **TS more correct** (no drift from the default).
13. **`setNodeAsset` for an unknown id.** TS treats an unknown `assetId` as clearing the asset (`model-assets.ts:75-78`, `asset` undefined then `asset?.id` undefined). Rust ignores it (`model_assets.rs:146-155`). **Rust better** (a typo does not wipe a node's asset).
14. **Video playback input.** Rust drops non-finite start and speed (`model_assets.rs:173-182`). TS merges whatever the caller passes (`model-assets.ts:82-87`, no finite guard). **Rust better.**
15. **Dropping assets.** TS `dropAssets` adds nodes one call at a time (`model.ts:664-688`), which is one undo step only if the caller batches. Rust batches (`model_assets.rs:229-238`). **Rust better** (explicit single step).
16. **Adding assets.** Rust `add_asset` and `replace_asset` validate metadata (`model_assets.rs:51-61`, `98-111`) and cap the count (`MAX_ASSETS`). TS `addAsset` and `replaceAsset` do not check (`model-assets.ts:28-43`). **Rust better.**
17. **`addZoneItem` on a kind that can't carry the item.** TS returns `undefined` without changing anything (`model-zones.ts:219-221`). Rust returns the item it built even though `set_zone_items` refused it (`model_zones.rs:172-195`). **TS more correct.**
18. **`connectNewZoneItem` with no zone.** TS returns `true` (consumed: the virtual handle is never a real link, `model-zones.ts:373`). Rust returns `false` (`model_zones.rs:362-364`), so a caller may fall through to a link on `NEW_ITEM_HANDLE`. **TS safer**; check the Rust caller.
19. **`setZoneItemType` to inferred for a texture item.** TS keeps the texture type only when it is not a texture (`model-zones.ts:260-261`: `!isTexture(current)`). Rust keeps whatever the current type is (`model_zones.rs:232`). **TS more correct**: a texture type is never picked into the input.
20. **Zone spacing.** TS `ZONE_SPACING = 450` (`model-zones.ts:38`). Rust `ZONE_SPACING = 500.0` (`model_zones.rs:19`). Visible layout difference. **TS is the current value**; Rust is out of date.
21. **Zone item kind carries.** TS `carriesItem` (`zones/descriptors.ts:142-144`) lets textures in only for simulation and passes. Rust `carries_item` in `zones.rs` is consulted in `set_zone_items` (`model_zones.rs:106`). Same rule, verified by name only.
22. **Repeat SKIP output.** TS adds `skip` only to simulation outputs (`model-zones.ts:116`). Rust adds `skip` to every non-repeat output, including passes (`model_zones.rs:51-55`). **TS correct**; Rust writes an extra value on passes zones.
23. **`clampIterations`.** TS maps non-finite input to the default and floors at 0 (`zones/descriptors.ts:165-168`). Rust takes `u32` and only applies `min(MAX_ITERATIONS)` (`model_zones.rs:351`). Equivalent for `u32`, but non-finite handling is lost at the boundary (fine in Rust's type system).
24. **Undo recording.** TS commands do not record history; the editor calls `recordHistory` after a debounce (`model.ts:122-137`, `fixtures/scenario.ts:11-16`). Rust `changed()` records a step on every edit unless batched or in a gesture (`model.rs:143-160`), and `edit_gesture` folds gesture steps (`model.rs:177-200`). Different mechanism: undo totals match, but a scenario's `recordHistory` has no Rust analogue, and the Rust step count per command differs. **Rust's gesture folding is better** for scrubbing; TS's debounce is the editor's choice.
25. **Stale Match links.** Rust `drop_stale_case_links` runs inside every `changed()` (`model.rs:143-160` calls it; defined at `model_interface.rs:189-220`) and removes links into Match cases the enum no longer has. TS keeps links the node does not show as "unavailable": they are ignored and not drawn (`model-base.ts:905-914`, `unavailableEdges`). **Decision needed.** The TS model keeps the link so it reappears when the variant returns; Rust deletes it. Index Switch cases are dropped explicitly in TS (`model-custom.ts:139-145`), so only Match-style case handles differ.
26. **Group input value defaults and ranges.** TS and Rust both clear default and range when unset (`model-groups.ts:1269-1273`, `1247-1263`; Rust `model_interface.rs:152-163`, `model_groups.rs:776-793`). Same.
27. **Group output type inference.** TS `buildBoundaryNode` takes `typeResolver.inferHandleType(representative)` (`editing.ts:182`). Rust takes `resolve_output_handle_type` of the first source (`model_groups.rs:262`, `282`). Probably equal; `inferHandleType` is not read here. Verify.
28. **Variant offer and type-owner setters.** TS `setVariantOffered` and `setHandleTypeOwner` (`model-groups.ts:1182-1212`, `1147-1157`) match Rust (`model_interface.rs:95-140`, `37-63`). Equal.
29. **Import: UTF-8 and bundle checks.** TS `unpackBundle` decodes the JSON leniently with `strFromU8` (`assets/bundle.ts:101`). Rust rejects non-UTF-8 JSON as `NotABundle` (`bundle.rs:103-...`, `String::from_utf8`), and checks each entry's declared size against its real length (`bundle.rs` read loop). **Rust better** (stricter, no silent replacement characters).
30. **Import: `importGroups` also drops file-level altered assets.** TS `verifiedFiles` returns `altered` (`bundle.ts:109-125`). Rust `read_groups` removes altered assets from `file.assets` (`import_groups.rs:137-139`), so an altered asset is not added. Same result, different place.
31. **Import: content equality.** TS `documentContent` compares `serialiseNode`/`serialiseEdge` with `stableStringify` (`model-groups.ts:88-97`, `editing.ts:51-57`). Rust `content_of` compares `serde_json::Value`s of the raw `GraphDocument` (`import_groups.rs:156-165`). The two may differ on fields the TS serialiser normalises (defaults, empty maps). A project's own definition can then look different when it is not. **Risk; verify against fixtures.**
32. **Image size on import.** TS takes the browser's `createImageBitmap` size (`editor/src/lib/assets.ts:24-29`), which applies EXIF orientation by default. Rust `image_size` applies orientation explicitly (`import.rs:100-123`). Equal in intent.
33. **Preview viewer creation.** TS `ensureViewer` uses `setInterface` (`model-preview.ts:79-89`). Rust pushes the handle and does not re-fit (`model_preview.rs:145-155`). **TS more correct** if `setInterface` does more than store; check `setInterface` in `model-base.ts`.
34. **Viewer removal skips library refs.** Both do this (`model-preview.ts:112-113`, `model_preview.rs:179`). Equal.
35. **Frame tint and note.** TS keeps them as typed node fields (`frames/analysis.ts:5-14`, `graph/schema.ts:151`). Rust keeps them in the untyped `NodeData.extra` map (`graph/frames.rs:126-153`). Same JSON if the serializer writes `extra` flat; **Rust worse** for type safety.
36. **`estimateFrameHeader` location.** TS `layout/layout.ts:93`, Rust `graph/frames.rs:304-314`. Constants not compared here.

## 4. Rust better

1. Unique "Group N" labels: `model_groups.rs:55-67`.
2. Typed `FrameTint` enum with `from_id` and `ALL`: `graph/frames.rs:74-123`.
3. Gesture folding for undo: `model.rs:177-200`, used by `set_video_playback_step` (`model_assets.rs:165-194`) and `set_color_ramp_gesture` (`nodes/color_ramp.rs:609`).
4. `drop_nodes` moves positions and frames in one edit: `model_frames.rs:91-112`.
5. Asset validation, and count cap on add and replace: `model_assets.rs:51-61`, `98-111`; `asset.rs:105-129`.
6. `set_node_asset` ignores unknown ids: `model_assets.rs:146-155`.
7. Finite guard on playback: `model_assets.rs:173-182`.
8. `drop_assets` in one undo step: `model_assets.rs:229-238`.
9. Stricter bundle reading (no lenient UTF-8, size verification): `bundle.rs:103-...`.
10. `add_type_variable` names: `model_groups.rs:941-945`.
11. Trimmed and non-empty type-variable names: `model_groups.rs:973-975`.
12. Cycle-safe `frames_around` (`graph/frames.rs:177-188`), though TS never builds a cycle in `frameOf` either.

## 5. Rust-only / obsolete

Rust-only, no TS counterpart (verify whether wanted):
- `model_groups.rs:850-852` `toggle_variants()` wrapper over `crate::types::toggle_variants`.
- `model_groups.rs:908-927` `move_handle`: TS has no group handle reorder (grep finds none).
- `model_groups.rs:562-565` `outdated_library_label`: no equivalent found in the TS `model-groups.ts` (not grepped across the whole package).
- `model_groups.rs:99-112` `add_instance_of` is an internal helper for `create_group` and `createGroup`.
- `model_interface.rs:189-220` `drop_stale_case_links`: see section 3.25.
- `model_frames.rs:91-112` `drop_nodes`: app-facing, see Missing 14.
- `model_textures.rs:18-23` `pass_analysis` accessor.
- `model_edits.rs:12-19` `VariableChoice` struct; `model_zones.rs:21-25` `ZoneNodes` struct; `model_assets.rs:21-33` `Imported` and `PlaybackChange` structs (API shapes).
- `assets/import.rs:44-55` `VideoProbe` trait and `NoVideos` probe.
- `import_groups.rs:71-76` `GroupsBundle`, `read_groups`, `GroupsReadError`.
- `graph/frames.rs:37-53` `Bounds::right/bottom/center/contains`: helpers the TS geometry does not expose in this form.
- `nodes/color_ramp.rs:609` `set_color_ramp_gesture`.

Obsolete or dead in Rust: none found in the files read. Not checked: callers of `GraphModel` methods outside `shader-graph/src/graph` (the app crate), so an unused method there would not show.

## 6. Scenario fixtures at risk

Blocking for all 42 (`/Volumes/T7WA/GitHub/webgpu-nodes/fixtures/scenarios/*.json`):
- There is no Rust scenario runner, no command dispatcher, no `observe`, no `getProjectJson`/`parseProject` round-trip and no `recordHistory`. TS side: `fixtures/scenarios.test.ts`, `fixtures/scenario.ts:112-249`, `graph/commands.ts:8-108` (the 100+ command names and `applyCommand`). Grep of the Rust crates for `scenario`, `fixtures`, `apply_command` finds nothing.
- Sequential ids are not injectable. TS builds the model with `sequentialIds()` (`scenarios.test.ts:31`, `model-base.ts:141`). Rust `new_id()` is a global UUID v4 (`graph/document.rs:12-14`) called directly from every model file. Every scenario that names `id1`, `id6`, `id11` or similar cannot pass until the id source is injected. The **order** of id allocation must also match TS (see the list below).

Feature-level risk, assuming the harness exists:
1. `group-selection-builds-interface`: **fails on id order.** Expects group node `id6` and definition `id5` with inputs `id1` and outputs `id3` (`expect.documents[""].nodes`, `expect.groups.id5`). TS allocates input handle, input node, output handle, output node, definition ref, group node (`model-groups.ts:451-473`, `buildBoundaryNode` at `editing.ts:161-198`). Rust allocates the group node id first (`model_groups.rs:250`), then the boundary nodes (`251-253`), then handles (`263`, `283`), then the reference (`320`). Result: no `id5` and no `id6`.
2. `ungroup-restores-nodes`: depends on 1 (it ungroups `id6`) and on id allocation in `ungroup_node` (TS `model-groups.ts:638`, `cloneSubgraph` in `editing.ts:64-92`: node ids, then edge ids, then boundary edge ids). Rust `ungroup_node` (`model_groups.rs:391`, `clone_subgraph` at `model.rs:1428`) allocates in the same order, so this one can pass once 1 is fixed and ids are injected.
3. `undo-connections-and-deletes` and `zone-undo-edits`: `expect.history.undoAll = "start"` compares a re-serialised project JSON with the starting one. Rust records a history step on every `changed()` (`model.rs:143-160`) and has no `recordHistory`. Feasible only if the start snapshot matches Rust's serialisation exactly (defaults, omitted empties). `zone-undo-edits` also depends on item 1's ids via `groupSelection` on `sum` (no id is checked, so only the history matters).
4. `passes-zone-created`: nodes `pass-repeat-input` and `pass-repeat-output` match in Rust, but Rust gives the passes output a `skip` value and the input no `iterations` (`model_zones.rs:43-55`). Not checked by the fixture; the saved project and `parseProject` round-trip could differ from TS. **At risk, low**.
5. `passes-zone-in-repeat-invalid`: expects the reason "can't repeat whole passes" from the zone analysis (`zones.rs`, outside this report). **At risk**; depends on `zones.rs` reasons.
6. `zone-link-leaving-into-sink-invalid` and `zone-nested-link-valid`: zone analysis and reasons (`zones.rs`, not reviewed here). **At risk**.
7. `repeat-zone-created` and `simulation-zone-created`: nodes match. `repeat-zone-created` also expects `codegen: ok` (codegen port, out of scope). `simulation-zone-created` passes on nodes if ids are injected.
8. `zone-items-add-retype-remove`: `results[0]` is `{id, label, type}` (serde names of `ZoneItem`, `types.rs`, not checked). `results[1..2]` are `null` for void TS methods; Rust `remove_zone_item` returns `()`, so the harness must map that to `null`. **At risk** until the serialised names are confirmed.
9. `zone-dropped-link-creates-inferred-item`: needs `connect_new_zone_item` (`model_zones.rs:359-415`) and item type resolution: `types: {z1: {"out:id1": "vec2f"}}`. Relies on `pick_item_type` and the resolver. **Plausible**.
10. `zone-max-iterations`: `maxIterations: 16` on `z1`. Rust `set_zone_max_iterations` (`model_zones.rs:343-353`) matches. **Passes once the harness exists.**
11. `index-switch-cases-drop-links`: Rust `set_index_switch_cases` (`model_zones.rs:420-446`) matches. **Passes.**
12. `custom-socket-names-must-be-identifiers`, `custom-socket-retype-drops-link`: Rust `rename_custom_socket` (`model_custom.rs:87-114`) and `set_custom_socket_type` (`117-129`) through `set_custom_sockets` (`23-42`), which calls `drop_unfit_links_among`. Match TS. **Passes** (ids permitting).
13. `group-enum-owner-variant`: Rust `add_handle` (`model_groups.rs:578-631`) allocates one id and sets owner after `owner_exists`. Matches. Expected label `Enum 1`, `Input 1`. **Passes** (ids permitting).
14. `group-handle-add-retype-remove`, `group-handle-default`, `variants-follow-type-variable`, `type-variable-removed-fixes-sockets`, `type-variable-forced-on-group-node`: Rust covers each (`model_groups.rs` and `model_interface.rs`). **Passes** (ids permitting).
15. `deep-clone-locked-library-group`: expects the library's own handle uuids (`0fc403a7-...`, `de465282-...`) in the clone. Rust `deep_clone_group` (`model_groups.rs:1077-1110`) keeps handle ids, so this passes only if the Rust library JSON is byte-identical to TS. **At risk**: check `library` loading.
16. `delete-frame-keeps-its-nodes`, `frame-holds-and-releases-nodes`: Rust `delete_nodes` frame rule (`model.rs:817-863`) and `frame_nodes` / `remove_from_frame` (`model_frames.rs:34-76`, `157-188`) match. The frame node id `id1` needs injected ids.
17. `delete-nodes-removes-links`, `dissolve-chain-links-around`, `duplicate-keeps-inner-links`, `paste-keeps-inner-links`: Rust matches in logic (`model.rs:817-906`, `944-1034`). `duplicate` places the copies at (40, 40) in Rust; the fixture does not check positions. **Pass** given ids.
18. `reroute-carries-type`, `reroute-edge-through-new-reroute`: `reroute_edges` (`model_edits.rs:46-116`) allocates the reroute id before its links, as TS does (`model-edits.ts:334-357`). **Passes** given ids; reroute type comes from the resolver.
19. `preview-node-replaces-link`: `preview_node` (`model_preview.rs:22-123`) matches TS. **Passes.**
20. `group-output-one-link-at-a-time`: enter and exit group (`model.rs:307-317`) and the Group Output connect rule (`model.rs:1169-1174`) match. **Passes.**
21. `reset-restores-default-values`: `reset_nodes` (`model.rs:742-754`). **Passes** for the checked `values`; curve gap is not checked.
22. `set-node-type-picks-type`, `generic-node-takes-link-type`, `connect-*`: connect and type resolution live outside this report (`model.rs` connect and resolver). **Not assessed here.**
23. `type-owned-input-link-kept`, `type-variable-decided-by-link`, `type-variable-first-type-unlinked`: no commands; check the loaded project's types, hidden inputs and unavailable links. Rust `hidden_inputs` (`model.rs:588-`) and `unavailable_links` (`model.rs:523`) exist; not verified in depth. **At risk**.
24. `setVariantsBy`, `setVariableType`: Rust matches (`model_interface.rs:68-90`, `model_groups.rs:1063-1072`). **Passes**.

Summary: nothing can run until the harness and injectable ids exist. Of the 42, the 1 clearly failing on ordering is `group-selection-builds-interface`, plus `ungroup-restores-nodes` which depends on it. The history-based `undo-connections-and-deletes` and `zone-undo-edits` depend on serialisation equality. Passes-related zone fixtures pass on nodes only, but Rust writes extra zone data that the saved project would reveal.

## 7. Porting notes

1. **Inject the id source.** Replace the global `new_id()` (`graph/document.rs:12`) with a source held by `GraphModel` (TS `newId: IdSource`, `model-base.ts:141`, `ids.ts:5`). Keep TS allocation order exactly (see Section 6.1).
2. **Port the command surface** (`graph/commands.ts`) as a typed enum plus a JSON dispatcher, with `observe` (`fixtures/scenario.ts`) and `getProjectJson`/`parseProject`. Without it no scenario runs.
3. **Passes zones:** give `createZone` the `counted` rule (`model-zones.ts:95`), no `skip` for passes (`:116`), `sizeNodeOf` (`zones/descriptors.ts:344`), and `keepsTextures` in format and size (`model-zones.ts:275`, `295`). Set `ZONE_SPACING` to 450 (`model-zones.ts:38`).
4. **Definition-level link drop:** extend `drop_unfit_links_to_instances` to the definition's own boundary links (`model-groups.ts:1495-1532`), and call it from `set_handle_type` and `set_type_variable`.
5. **Group geometry:** use node `width`/`height` in `group_selection` and `ungroup_node` (`editing.ts:96-113`, `model-groups.ts:632-636`). Confirm first whether Rust's `GraphNode` carries `width`/`height` (not checked; `model.rs` `GraphNode` definition was not read).
6. **Group label checks:** port `isLabelAvailable` (`model-groups.ts:899-913`) and use it in `set_group_label`.
7. **Reset and toggles:** add `is_locked` guards to `reset_nodes` and `toggle_unlinked_sockets` (`model-edits.ts:240`, `265`), and reset `curve` (`:252`).
8. **Node labels:** store `None` when the trimmed label equals the default (`model-edits.ts:301-303`).
9. **Paste placement:** make `paste_nodes` without a position use zero offset (`model-edits.ts:80-85`), or change the TS contract and both docs. Right now the Rust doc comment (`model.rs:969-972`) and code disagree.
10. **Zone items:** `add_zone_item` returns `None` when the kind cannot carry the item (`model-zones.ts:220`); `set_zone_item_type` keeps only non-texture current types (`:260-261`).
11. **`connect_new_zone_item`:** return `true` when there is no zone, as TS does (`model-zones.ts:373`), after checking callers.
12. **Video time tolerance:** port `VIDEO_TIME_TOLERANCE` and the shifted `videoTime` (`assets/assets.ts:131-156`). The `assets.test.ts` cases for it are the spec.
13. **Render Texture move:** add `move_render_item` (`model-custom.ts:280-291`).
14. **Preview viewers:** route `ensure_viewer` through the interface setter the TS uses (`model-preview.ts:87`).
15. **Import content equality:** `content_of` (`import_groups.rs:156-165`) should compare the same normalised form as TS `documentContent` (`model-groups.ts:88-97`) so an identical definition is not copied.
16. **Archived library versions:** port `fetchArchivedVersions` and `loadArchivedVersion` (`model-base.ts:747-`) or record that Rust does not support old library refs. Affects import (`model-groups.ts:292`) and load (`model.ts:576`).
17. **Stale Match links:** decide between TS's "unavailable, kept" (`model-base.ts:905-914`) and Rust's automatic removal (`model_interface.rs:189-220`), and align both, since `drop_stale_case_links` runs on every `changed()`.
18. **Delete definition:** Rust should refuse a referenced definition as TS does (`model-groups.ts:926-929`), or the Rust doc comment and TS doc must agree on deleting instances.
19. **Groups JSON schema:** TS requires `assets` and `dependencies` (`schema.ts:198-216`). Mirror it, or document Rust's leniency.
20. **Frame-handles cache:** if `hydrate` in Rust needs the definition-level set, port `frameHandleIds` (`frame-handles.ts:35-157`) rather than deriving it per path in codegen.
21. **Asset probes:** the core only needs the `VideoProbe` contract (`assets/import.rs:44-55`). Verify the app's probe matches the TS editor's packet-rate method (`editor/src/lib/assets.ts:5-22`).
22. **Undo model:** Rust records on every `changed()`; TS records on `recordHistory`. Choose one. The gesture folding in Rust (`model.rs:177-200`) is the better base for scrubbing; keep the TS explicit steps as the scenario contract.
23. **Tests as spec:** TS editing tests (`graph/model-edits.test.ts`, `graph/import-groups.test.ts`, `frames/frames.test.ts`, `graph/model-preview.test.ts`, `assets/assets.test.ts`) are listed in Section 1; the Rust tests cover the same names in most cases. Check `tests/assets.rs` for the video time tolerance tests, which are missing.
24. **Errors in Rust `set_group_label`:** `set_group_label` requires `self.node(node_id)` via `definition_ref`, not the active path. TS prefers the parent document when inside a group (`model-groups.ts:884-888`). Check nested-label edits.

Notes on what was not read: `model-base.ts` helpers used here (`setInterface`, `invalidateTypes`, `typesAt`, `unavailableEdges`, `fetchArchivedVersions`) were read only where cited; `zones/descriptors.ts` only at the helpers cited; `enums.ts` helpers (`groupConstants`, `hiddenInputsOf`, `fitVariants`) were not compared line by line; `app/src/assets.rs` and `editor/src/lib/graph-manager.svelte.ts` were not reviewed.
