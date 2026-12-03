> Record of the Rust port, finished 2026-12. Kept for reference; the code and the AGENTS files are the current source.

# 08 Supporting modules: TS core vs Rust port

Scope: TS `packages/core/src/{library,layout,catalog/add-menu.ts,screen,assets,scenes,result.ts,index.ts}` against the older Rust port `webgpu-nodes-gpui/crates/{shader-graph/src/{library.rs,layout/*,catalog.rs,assets/*},screen,export}`. Read-only. Line numbers are as of this snapshot.

Related TS code outside the listed paths but needed for the comparison: `graph/model.ts:288-470` (connectable entries, handle choice, connected add), `graph/branches.ts`, `graph/model.ts:770-830` (layoutDocument), `graph/model-zones.ts:38` (ZONE_SPACING), `editor/src/lib/assets.ts` (image/video probing), `editor/src/lib/exports.ts` (export), `editor/src/lib/components/screen/*` (gestures).

---

## 1. Mapping

| TS (current)                                                                                                              | Rust (older port)                                                                                                                                                  | Notes                                                                                                        |
| ------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------ |
| `library/index.ts` (standard library list, `toEntry`, `loadArchivedVersion`)                                              | `shader-graph/src/library.rs`                                                                                                                                      | Rust hardcodes 52 JSON files via `include_str!`; TS lists 64.                                                |
| `library/version.ts` (`libraryRef`, `parseLibraryRef`, `libraryVersion`, cyrb53)                                          | `library.rs:210-213, 433-468` (`make_ref`, `parse_ref`, `version_of`, SHA-256)                                                                                     | Different hash function and output length. See 3.1.                                                          |
| `library/versions/index.ts` (~64 archived versions, dynamic import)                                                       | `library.rs:208` `OLDER_SOURCES` (empty)                                                                                                                           | TS flag `ARCHIVED_VERSIONS_ENABLED = false` (`library/index.ts:80`) so nothing is loaded in TS today either. |
| `library/*.json`                                                                                                          | `shader-graph/src/library/*.json`                                                                                                                                  | Different snapshot. See 3.2.                                                                                 |
| `layout/layout.ts` (ELK graph build, blocks, positions, estimates)                                                        | `layout/compute.rs`, `layout/geometry.rs`, `layout/elk.rs`, `layout/mod.rs`                                                                                        | Rust `elk.rs` calls `elk_layout::layout_value`.                                                              |
| `graph/branches.ts` (`rerouteBranches`)                                                                                   | `layout/branches.rs`                                                                                                                                               | Same constant (240) and logic.                                                                               |
| `graph/frames`/`frames/geometry.ts` (`frameRects`, `estimateFrameHeader`)                                                 | `graph/frames.rs:304-315` (`estimate_frame_header`), `frame_rects`                                                                                                 |                                                                                                              |
| `catalog/add-menu.ts` (entries, sections, uFuzzy search, highlight parts)                                                 | `catalog.rs` (entries, sections, hand-written search)                                                                                                              |                                                                                                              |
| `graph/model.ts:288-470` (`connectableEntries`, `entryHandleFor`, `addMenuEntryConnected`)                                | `catalog.rs:573-694` (`entry_handle_for`, `connectable_entries`, `add_entry_connected`)                                                                            | Rust lives in `catalog.rs`.                                                                                  |
| `screen/screen.ts` (model, split/join/close/dock/edges), `screen/schema.ts`                                               | `screen/src/lib.rs` (model), `screen/src/gestures.rs` (pure gesture→operation), `screen/src/view.rs` (GPUI)                                                        | Rust `screen` crate depends on `gpui`/`gpui-component`.                                                      |
| TS gestures: `editor/src/lib/components/screen/screen-controls.ts`, `ScreenLayout.svelte`                                 | `screen/src/gestures.rs`, `screen/src/view.rs`                                                                                                                     |                                                                                                              |
| TS screen persistence: `graph/schema.ts:193` (`layout: ScreenSchema` on `GraphProject`), `graph/model-base.ts:151,319`    | `app/src/layout.rs` (stores into `GraphProject.extra` JSON)                                                                                                        | Rust core has no screen field.                                                                               |
| `assets/assets.ts` (metadata schemas, `assetFile`, `isAssetPath`, `assetKindOf`, `assetHash`, video playback)             | `assets/asset.rs`, `assets/mod.rs`                                                                                                                                 |                                                                                                              |
| `assets/bundle.ts` (`packBundle`, `unpackBundle`, `verifiedFiles`)                                                        | `assets/bundle.rs`                                                                                                                                                 | fflate → zip crate.                                                                                          |
| (browser) `editor/src/lib/assets.ts` (`describeAsset`, `probeImage` via `createImageBitmap`, `probeVideo` via mediabunny) | `assets/import.rs` (`describe_asset`, `image_size` via `image` crate header read, `VideoProbe` trait)                                                              |                                                                                                              |
| `scenes/index.ts` + `scenes/default.json`, `debug.json` (`defaultScene`, `debugScene`)                                    | No core equivalent; `crates/app/scenes/default.json` (3 definitions, TS has 6), `crates/app/scenes/voronoi.wgnodes`, `crates/app/src/scenes.rs` (benchmark loader) |                                                                                                              |
| `result.ts` (`Result`, `ok`, `err`)                                                                                       | Native `Result` + `thiserror`                                                                                                                                      | No module needed.                                                                                            |
| `index.ts` (public API re-exports)                                                                                        | `shader-graph/src/lib.rs` (`pub mod` list)                                                                                                                         |                                                                                                              |
| `editor/src/lib/exports.ts` (mediabunny, mp4/webm)                                                                        | `crates/export/src/{lib,encode,run}.rs` (ffmpeg-next, mov/mkv, ProRes/DNxHR/FFV1/PNG/QTRLE)                                                                        | Export is not in TS core.                                                                                    |

---

## 2. Missing in Rust

### library

- `core/src/library/index.ts:79-80` `ARCHIVED_VERSIONS_ENABLED` and `:191-194` `loadArchivedVersion`: no Rust counterpart. Rust has a static `OLDER_SOURCES` (empty) plus `find_in` (`library.rs:334-340`). Acceptable as-is while the flag is off, but the TS flag's intent (async load of archived files) has no equivalent.
- Twelve TS entries absent from the Rust `SOURCES` list (`library.rs:13-204`):
  `std-flow-error`, `std-flow-legend`, `std-flow-to-color`, `std-flow-wheel`, `std-image-gradient`, `std-lucas-kanade-step`, `std-luma`, `std-motion-arrows`, `std-optical-flow`, `std-previous-frame`, `std-sample-cubic`, `std-warp` (all in `core/src/library/index.ts:53-67` and `:102-167`). These are the motion / flow / feedback groups the motion-estimation plan depends on.
- The Rust `LibraryFile` (`library.rs:224-238`) has no `aliases` default difference, but TS `LibraryFileSchema` (`library/index.ts:83-94`) validates `section`/`aliases` with defaults; Rust `#[serde(default)]` matches. No gap.

### layout

- Pull-into-zone fixpoint: `core/src/layout/layout.ts:318-333` (the `for (let pulled = true; pulled;)` loop that adds nodes outside a straddling frame into a zone, and the `around` rule at `:326-331`). Rust `layout_blocks` (`compute.rs:405-494`) has no equivalent; it only skips straddling frames (`compute.rs:451-457`). Result: a frame holding a zone's part plus constants feeding it is dropped from the layout in Rust but laid out in TS.
- `estimateFrameHeader` empty-note rule: TS `layout.ts:94` treats `""` as no lines. Rust `graph/frames.rs:306` (`note.map_or_else(Vec::new, split)`) gives one line for `Some("")`.
- TS per-child default: `layout.ts:195` `child.x ?? 0` / `:196`. Rust errors instead (`compute.rs:330-335`).
- TS ELK in-process shim for `document`: `layout.ts:227-241` (`loadElk`, lazy import). Rust needs no shim, but the equivalent behaviour question (does `elk-layout` run on `wasm32-unknown-unknown`?) is open, see section 7.

### catalog / add-menu

- uFuzzy search: `add-menu.ts:1,392-404,421-430,433-446,448-476,487-505` (`insertions`, `typos`, out-of-order permutation up to `OUT_OF_ORDER = 3`, one-typo mode). Rust has no port; it uses a hand-written matcher (`catalog.rs:782-869`).
- Per-type entry expansion: `graph/model.ts:297-332` (`connectableEntries`/`typedOf`) offers one entry per type for picked-type nodes, e.g. "Declare vec3f" for a vec3f input, and "Declare vec2f"…"Declare vec4f" for an f32 output. Rust `connectable_entries` (`catalog.rs:632-642`) only filters the single default entry through `entry_handle_for`.
- Entry `choices` filtering by `typeFamily` (`model.ts:305-307`, `typedOf`): no Rust counterpart.
- `highlightParts` (`add-menu.ts:576-591`): no Rust equivalent. Rust returns byte ranges only (`catalog.rs:698-707`); splitting text into parts happens in UI.
- `groupResults`: Rust has `group_by_search_section` (`catalog.rs:712-734`); equivalent, but section ordering in TS is `new Set(...)` over results; Rust does the same. No gap.
- `zone:passes` search: TS aliases `["Loop","Iterate","Multipass","For Loop"]` (`add-menu.ts:242-244`). Rust adds `"Feedback Loop"` and `"Ping Pong"` (`catalog.rs:292-301`). See section 3.

### screen

- `defaultScreen()` (`screen/screen.ts:62-82`): no Rust equivalent. TS ids are strings (`"preview"`, `"graph"`, `"timeline"`); Rust uses `AreaId(u64)` (`screen/src/lib.rs:22-23`), with no default layout in the core crate.
- Graph editor state on areas: TS `GraphEditorState` (`screen.ts:14-20`) with `path` and `viewport`, plus `EditorState` union (`:22-23`) and `cloneEditor` (`:52-60`). Rust `Screen<E>` is generic over `E`; the graph/preview/timeline/assets variants live in the app/UI. Not a model gap, but the TS discriminated union and its schema (`schema.ts:14-23`, `EditorSchema` with `path` depth cap `MAX_GROUP_DEPTH`) have no Rust core counterpart.
- `ViewportSchema` / `FractionSchema` (`schema.ts:6-12`): not in Rust core.
- Project persistence of the screen: `graph/schema.ts:193` and `graph/model-base.ts:151,319` (`project.layout ?? defaultScreen()`). Rust `GraphProject` has no `layout`; `app/src/layout.rs` stores it in `extra` (`layout.rs:1-3,52`).
- `swapAreas` (`screen.ts:110-118`) returns the same screen when `a === b`; Rust `swap` returns `None` (`screen/src/lib.rs:281-283`). Behaviour is equivalent at the call site only if callers treat `None` as "no change".

### assets

- `VIDEO_TIME_TOLERANCE` (`assets.ts:131`) and its use in `videoTime` (`assets.ts:144-145`): absent in Rust `video_time` (`assets/asset.rs:258-274`). The TS comment explains the f32 and WebM-millisecond rounding it guards against.
- `ASSET_FOLDERS` / `AssetSchema` validation of `duration`/`frameRate` as `minValue(0)`: Rust `is_valid` (`asset.rs:105-129`) checks the same, so no gap.
- `frameInterval` uses `Math.fround` (`assets.ts:122`); Rust does `f64::from((1.0 / video.frame_rate) as f32)` (`asset.rs:250`). Equivalent.
- Image probing: TS `probeImage` decodes via `createImageBitmap` (`editor/src/lib/assets.ts:24-30`), Rust header-only read. No gap, different method.
- Video probing: TS mediabunny `probeVideo` (`editor/src/lib/assets.ts:9-22`) reads display size, `computeDuration`, and average packet rate over 600 packets. Rust has no probe; it's a trait (`assets/import.rs:44-55`) with `NoVideos` that always fails. Nothing decodes video in Rust core yet.

### scenes

- TS `defaultScene` and `debugScene` (`scenes/index.ts:9-12`, `scenes/default.json`, `scenes/debug.json`). Rust has no `debugScene`, and `app/scenes/default.json` (3 definitions) is not the TS default (6 definitions). See 3.4.

### index.ts (public API)

- TS exports `defaultScene` (`index.ts:38-39`) and the whole surface via `export *`. Rust `lib.rs` exports modules but no equivalent facade or `wasm-bindgen` boundary exists yet; that's a porting item, not a behaviour gap.

### export

- Nothing in TS core. TS export is `editor/src/lib/exports.ts` (`VIDEO_FORMATS` mp4/webm at `:16-19`, quality at `:21-25`, `VideoExport` at `:27-34`). Rust `export` has no WASM path.

---

## 3. Different behaviour

### 3.1 Library version hash (high impact)

- TS: `library/version.ts:23-34` hashes `stableStringify` of `{nodes (id,type,data,group), edges, typeVariables, inputs, outputs, defaults}` with cyrb53 (`:37-49`), printed as 14 hex digits (`:48`), iterating UTF-16 code units (`charCodeAt`, `:41`).
- Rust: `library.rs:440-468` hashes sorted `serde_json` output with SHA-256 truncated to 8 bytes, printed as 16 hex digits (`VERSION_BYTES = 8`, `:213`).
- Consequences: a ref like `std-remap@<14 hex>` from TS never resolves in Rust and vice versa. Any saved project that references a library group breaks across the two. Rust's `sorted` (`:471-481`) and TS `stableStringify` (imported from `graph/editing`) may also differ on number formatting (serde_json keeps `1.0`; JS prints `1`).

### 3.2 Library contents differ (high impact)

- Checked with a script comparing the parsed JSON of the 52 files present in both trees:
    - None are semantically equal. Node ids (UUIDs) differ in every file checked (e.g. `std-remap`: node `d51ee573-…` in TS vs `0a2fe0a3-…` in Rust). Node positions differ too.
    - Hash-relevant content (nodes/edges/typeVariables/inputs/outputs/defaults) differs in all 52, so every version id differs (see 3.1).
    - Dependency refs differ in 30 files, e.g. `std-box-blur` depends on `std-box-blur-once@0b8c499ff148ae` in TS and `@5e339a7ba0134ddd` in Rust.
- Conclusion: the Rust JSON is an older generated snapshot. It should be replaced by the TS `library/*.json` (generated by `bun run stdlib:build`, per `packages/core/AGENTS.md`), not maintained separately.

### 3.3 Layout geometry and block handling

- Fixpoint pull (TS `layout.ts:318-333`): missing in Rust (see section 2).
- `top_left` on no positions: TS returns `{x: Infinity, y: Infinity}` (`layout.ts:419-427`) and then `dx`/`dy` become NaN/Infinity; Rust returns `None`, warns, and returns an empty map (`compute.rs:194-200`, `:292-301`). Rust is safer but produces a different (empty) result than TS's broken one.
- Frame rect sort: TS `frames/geometry.ts:28` sorts deepest-first by `depth` only (stable on insertion order); Rust `graph/frames.rs` sorts by depth then id. Only matters for equal-depth frames, and those are independent, so layouts should match.
- Numeric precision: TS works in f64 throughout. Rust `NodeGeometry` (`layout/geometry.rs:6-12`), `Point`, and `Bounds` are f32, and `json!` serialises f32 values (`compute.rs:90-97`). Node coordinates sent to ELK and read back are rounded to f32, so positions can differ in the last digits from TS.
- `estimate_frame_header` (see section 2 for empty note, plus): TS measures `label.length` in UTF-16 units (`layout.ts:95`); Rust `label.chars().count()` (`graph/frames.rs:309`). Differ for non-BMP text.
- Reroute geometry: Rust matches TS (`model.rs` `estimated_geometry`: 18x18, handles at 9; TS `model.ts:916-920`).
- Reroute offset 240 and branch logic match (`layout/branches.rs:8`, TS `graph/branches.ts:6,53`).
- Zone output offset: TS `ZONE_SPACING = 450` (`graph/model-zones.ts:38`) and upstream-add offset `ZONE_SPACING + NODE_WIDTH` = 630 (`graph/model.ts:437-438`, `NODE_WIDTH = 180` at `model.ts:924`). Rust `ZONE_SPACING = 500` (`graph/model_zones.rs:19`, used at `:62`) and upstream offset `500 + 180` (`catalog.rs:667-668`). Different zone placement.

### 3.4 Default scene

- TS `scenes/default.json` has 6 definitions; Rust `crates/app/scenes/default.json` has 3 (`json.load` check). The Rust file is a benchmark scene in `app`, not the core default.

### 3.5 Add menu

- Search ranking: TS uFuzzy with out-of-order permutation, insertion (`intraIns: Infinity`) and one-typo (`typos` config, `add-menu.ts:395-404`), then tiering (`:502`) and a stable sort. Rust: word-by-word greedy match (`catalog.rs:812-869`), typo tolerance only for queries of length ≥ 4 with a single edit (`:806-807`), and a final sort by `(tier, label length)` (`:989`). Results and ordering will differ for typical queries ("smst", "smoth", "vec2i value").
- Name matching: TS matches the label and heading with uFuzzy across all names; Rust `named` (`catalog.rs:888-893`) is substring-based with a minimum length of 2 unless the label equals the word.
- `zone:passes` aliases: TS (`add-menu.ts:242-244`) vs Rust (`catalog.rs:292-301`): Rust has extra aliases "Feedback Loop" and "Ping Pong". Search results differ for those queries.
- Link entries: TS `hidesLinks` (`nodes/misc.ts:11-13`) requires `type === "reroute"` and `data.hideLinks === true`. Rust filters `n.is(REROUTE) && n.data.hide_links == Some(true)` (`catalog.rs:328`). Equivalent.
- `add_entry_connected` for an upstream drop (`catalog.rs:664-672`, `:672`) uses 500+180 for zones, TS 450+180 (see 3.3).
- `entry_handle_for` for picked-type nodes: Rust takes `descriptor.inputs/outputs` after `fresh_node`, TS `freshNodeTypes` resolves types uncached (`model.ts:389-409`). Rust's `resolve_descriptor` / `model.resolve_output_handle_type` semantics are not verified here.
- `MAX_COMBINATIONS` (`add-menu.ts:407`, 64) is sliced after each `flatMap` (`:441-443`); Rust truncates after each choice (`catalog.rs:918`). Same bound, different intermediate lists; results differ only when more than 64 combinations exist.

### 3.6 Screen model

- `ScreenSchema` (`screen/schema.ts:25-52`) checks only sizes and unique ids; it does not check tiling. Rust `Screen::validate` (`screen/src/lib.rs:216-249`) also checks bounds, overlap, and total coverage. Rust stricter.
- `swap`: TS returns the same screen when `a === b` (`screen.ts:113`); Rust returns `None` (`lib.rs:282-283`).
- `dockArea` with `where === "center"`: TS sets the editor on the target, then closes source (`screen.ts:375-405`). Rust `dock` (`lib.rs:496-526`) matches.
- `joinAreas` overhang: TS compares `Math.abs(offset) >= limit` and cuts `keep` when `offset1 > 0` / `offset2 < 0` (`screen.ts:291-314`). Rust `join_with` (`lib.rs:419-443`) matches.
- Area ids: TS `"preview"`/`"graph"`/`"timeline"` strings; Rust `AreaId(u64)` from `Screen::new` index (`lib.rs:187-199`). Persisted layouts are not interchangeable.
- `edgeAt`, `edgeLimits`, `moveEdge`: Rust matches (`lib.rs:554-650`).

### 3.7 Assets and bundles

- Bundle JSON decoding: TS `strFromU8` is lenient (`bundle.ts:101`); Rust errors on non-UTF-8 JSON (`bundle.rs:153`).
- Declared size check: Rust checks the read length equals the declared size (`bundle.rs:145-151`); TS relies on fflate's `originalSize`/`size` filter only (`bundle.ts:72-89`).
- Media compression: TS stores media at level 0, JSON at level 6 (`bundle.ts:49-50`). Rust stores media (`bundle.rs:92-94`) and uses default deflate for JSON. Byte output differs; no test depends on byte-identical zips.
- `videoTime`: TS tolerance (`assets.ts:131,139-156`) vs Rust no tolerance (`asset.rs:258-274`). Behaviour differs at frame boundaries and at a loop's wrap by up to 1 ms.

### 3.8 Result type

- TS `Result<T,E>` (`result.ts:2`) is `{ok, value}|{ok, error}`; Rust `Result<T,E>`. Callers map trivially; no behavioural difference.

---

## 4. Rust better

1. Screen validation covers coverage and overlap (`screen/src/lib.rs:216-249`); TS `ScreenSchema` (`screen/schema.ts:43-51`) does not, so an out-of-tiling saved screen loads in TS.
2. Image size from header only (`assets/import.rs:100-123`) instead of a full `createImageBitmap` decode (`editor/src/lib/assets.ts:24-30`). Lower memory on large images, same EXIF handling (`import.rs:106-121`).
3. Bundle decoding is stricter: UTF-8 JSON required (`bundle.rs:153`), declared-size equality check (`bundle.rs:149`), entry count checked before inflating (`bundle.rs:109`).
4. `top_left` returns `None` rather than Infinity on an empty layout, with a warning (`compute.rs:194-200`, `:292-301`). TS (`layout.ts:419-427`) would propagate Infinity.
5. The `VideoProbe` trait (`assets/import.rs:44-55`) keeps the decoder out of core and gives tests a fake probe (`import.rs:174-180`). TS achieves the same with mediabunny in the editor, so this is a design parity point rather than a clear win.
6. Export codec range (`crates/export/src/lib.rs:50-160`: ProRes 422/4444, DNxHR, FFV1, PNG, QuickTime Animation, mov/mkv) is wider than TS (`exports.ts:16-19`: mp4 avc/hevc/av1/vp9, webm vp9/av1/vp8). Only useful where FFmpeg is available (native).

---

## 5. Rust-only / obsolete

- `crates/screen/src/view.rs` (1230 lines) and `gestures.rs` drawing parts: GPUI views. Obsolete for the Svelte/WASM path. The pure parts (`lib.rs` model, `gestures::corner_outcome`, `split_at`, `snap_half`) are worth keeping as the reference for TS (`editor/src/lib/components/screen/screen-controls.ts`) only if TS gesture logic is ported; otherwise drop.
- `crates/screen/Cargo.toml` depends on `gpui`, `gpui-component`, `theme`: keeping the model in this crate ties it to GPUI.
- `crates/export/*` (ffmpeg-next built from source via `build-zlib`, `Cargo.toml`): native-only. Obsolete for the WASM editor. TS `editor/src/lib/exports.ts` covers it.
- `crates/app/src/layout.rs` (330 lines): stores the screen in project `extra` JSON. Obsolete once the screen moves into core.
- `crates/app/src/group_bundles.rs`, `crates/app/src/scenes.rs`, `crates/app/src/assets.rs`: app-level file I/O; core logic they call (`assets/bundle.rs`) is in scope above.
- `library.rs` `OLDER_SOURCES` and `library_with_older_version`, `register_with`, `newer_version_label_with`, `resolve_with` (cfg(test) helpers, `library.rs:397-431`): test scaffolding; keep only what the TS archive path needs when it's enabled.
- `catalog.rs` hand-written search (`:782-1006`): replaced by the uFuzzy port if chosen (section 7).
- `layout/branches.rs`: duplicates `graph/branches.ts` logic; keep one.

---

## 6. Belongs in Rust core or TS?

| Module                                                                                                                                                                                                        | Verdict                                                                                                        | Reasons                                                                                                                                                                                                                                                                                                                     |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `library` (standard library list, refs, versions)                                                                                                                                                             | **Rust core**                                                                                                  | Refs are part of the graph model (group nodes reference them), validation and codegen read them, and `packages/core/AGENTS.md` says graph rules belong in core. Replace the Rust JSON with the TS JSON; decide the version hash once and use it in both (section 3.1).                                                      |
| `layout` (ELK placement, blocks, frame boxes, estimates)                                                                                                                                                      | **Rust core**                                                                                                  | Positions are saved on nodes, and `layoutDocument` is a model command (`model.ts:770-800`). Only the measurement callback (`measuredGeometry`, `model.ts:826-830`) is front-end: keep it as an injected closure, as Rust already does (`layout/mod.rs:41-49`). Needs the pull fixpoint and an ELK parity check (section 7). |
| `catalog/add-menu.ts`: entry model, sections, creation and connection rules (`withOptions`, `nodeChoices`, `groupChoices`, `addMenuEntries`, `entryHandleFor`, `connectableEntries`, `addMenuEntryConnected`) | **Rust core**                                                                                                  | These are graph rules (which entries can take a dropped link, what gets created). Tests must match across front ends.                                                                                                                                                                                                       |
| `catalog/add-menu.ts`: search (`searchEntries`, `rank`, `combinations`)                                                                                                                                       | **Rust core, ported from uFuzzy** (preferred), or TS                                                           | Ranking determines which entry a query picks, which is behaviour, so one implementation is better. The matcher itself is pure string logic, not UI. If the team keeps search in TS, Rust needs only the entries API.                                                                                                        |
| `catalog/add-menu.ts`: `highlightParts`, `CATEGORY_LABELS` text, section rendering                                                                                                                            | **TS (UI)**                                                                                                    | Rendering spans and labels. Core can return byte ranges (as Rust already does).                                                                                                                                                                                                                                             |
| `screen/screen.ts` + `schema.ts` (model, split/join/close/dock/edges, validation)                                                                                                                             | **Rust core**                                                                                                  | Persisted on `GraphProject.layout` and validated on load (`graph/schema.ts:193`), so it's model state. Rust should add the field to `GraphProject`, use `validate` (stricter), and keep `AreaId` stable across save/load. Graph editor state (path/viewport) can stay generic.                                              |
| Screen gesture thresholds and pixel → operation mapping (`screen-controls.ts`, Rust `gestures.rs`)                                                                                                            | **TS (UI)**                                                                                                    | Pixel constants (`HEADER_HEIGHT`, `CORNER_DRAG_PX`) are front-end. Core takes fractions and tolerances.                                                                                                                                                                                                                     |
| `assets` metadata, `assetFile`/`isAssetPath`/`assetKindOf`, `assetHash`, `videoTime`, bundle pack/unpack/verify                                                                                               | **Rust core**                                                                                                  | Bundles are saved and loaded by core (`graph/document.ts` uses them per the grep). Hashing and path rules must match exactly.                                                                                                                                                                                               |
| Asset import probing (`describeAsset`: image size, video probe)                                                                                                                                               | **Split**: size from the decoder is platform; keep a `VideoProbe`-like boundary (Rust trait already does this) | Browser provides image/video probing today (`editor/src/lib/assets.ts`). Core should take `ImportFile`-like input plus a probe result.                                                                                                                                                                                      |
| `scenes` (`defaultScene`, `debugScene`)                                                                                                                                                                       | **Rust core (data) + TS uses it**                                                                              | Default project is part of the model's public surface (`index.ts:38-39`). Move the JSON into core and regenerate; drop the app copy.                                                                                                                                                                                        |
| `result.ts`                                                                                                                                                                                                   | **Neither (native Result)**                                                                                    | Rust `Result` covers it.                                                                                                                                                                                                                                                                                                    |
| `index.ts` (public API)                                                                                                                                                                                       | **Rust core: `lib.rs` plus a thin WASM facade**                                                                | The facade belongs in the WASM binding crate, not in core modules.                                                                                                                                                                                                                                                          |
| `export` (mp4/webm, codecs, progress)                                                                                                                                                                         | **TS for WASM path (mediabunny)**; keep the Rust ffmpeg crate only if a native/Tauri build needs it            | TS already implements the web export (`exports.ts`). Encoding isn't graph logic.                                                                                                                                                                                                                                            |

---

## 7. Porting notes

### ELK (`elk-layout`)

- Rust pins `elk-layout = "=0.12.2"` (`shader-graph/Cargo.toml:18`), a pure-Rust port of ELK Java from the elk-rs project (`~/.cargo/registry/src/*/elk-layout-0.12.2/README.md`). It exposes `layout_value(graph, "{}")` (`org-eclipse-elk-graph-json-0.12.2/src/org/eclipse/elk/graph/json/layout_api.rs:426`), which `elk.rs:9` calls.
- TS uses `elkjs@0.12.0` (`packages/core/package.json` `elkjs ^0.12.0`, `bun.lock:806`), a GWT build of ELK Java. The README's parity claim is against ELK Java on the elk-models corpus, not against elkjs output. **The ELK Java version each one tracks was not verified in this session** (no `node_modules/elkjs` in the repo to inspect). Before relying on parity, run both on the same inputs (default scene, stdlib groups, Voronoi groups, zones with frames) and diff positions.
- Use f64 for all layout numbers on the Rust side (`NodeGeometry`, `Point`) so ELK receives the same doubles as TS (section 3.3).
- `catch_layout` panic translation (`layout_api.rs`, referenced in README) relies on unwinding. On `wasm32-unknown-unknown` check whether panics unwind or abort, and whether `ensure_initialized` uses anything unavailable there. Not verified.
- The ELK JSON shape is the same as elkjs (README). The Rust `layout::elk` wrapper already isolates it (`elk.rs:1-2`), so swapping engines later is local.
- Size: ELK is large; TS loads it lazily (`layout.ts:224-241`). Measure the WASM size of `elk-layout` before committing.

### uFuzzy replacement

- No Rust crate reproduces uFuzzy's ranking. Options: (a) port uFuzzy (small, pure string logic; check its licence before copying), or (b) keep search in TS and let Rust expose entries only. The hand-written matcher (`catalog.rs:782-1006`) is not equivalent and should be replaced, not extended.

### fflate → zip

- `shader-graph/Cargo.toml:16` `zip = { version = "9.8.1", default-features = false, features = ["deflate"] }`: pure Rust deflate (no zstd/bzip2 C code), suitable for wasm32. Check `zip` 9.x's transitive dependencies for `getrandom`/`time` features before wasm build.
- `unzipSync` filter semantics (`bundle.ts:72-89`) map to `ZipArchive::by_index` with the same pre-inflate checks (`bundle.rs:109-151`). Already implemented.

### image crate

- `shader-graph/Cargo.toml:17` `image = { version = "0.25", default-features = false, features = ["png","jpeg","gif","webp","bmp","tiff"] }`: decoders are pure Rust and build for wasm32. Header reading (`import.rs:100-123`) is cheap. For the web build, consider dropping `gif`/`bmp`/`tiff` (TS takes whatever `createImageBitmap` accepts, so the accepted set differs by browser anyway). Decide whether the WASM core should read headers at all, or whether the editor passes sizes from `createImageBitmap` (today's TS path, `editor/src/lib/assets.ts:24-30`).

### uuid

- `shader-graph/Cargo.toml:21` `uuid = { version = "1", features = ["v4"] }`: needs the `js` feature of `getrandom` on `wasm32-unknown-unknown`. Used for ids across core, not just here.

### sha2

- `sha2 = "0.11"` (`Cargo.toml:14`): pure Rust, wasm OK. Matches `crypto.subtle` SHA-256 hex in `assets/assets.ts:92-95` (`bundle.rs:63-73`).

### cyrb53 (if chosen for version ids)

- Must iterate UTF-16 code units (`version.ts:41`, `str.encode_utf16()`), use 32-bit wrapping multiply (`Math.imul`), and produce `2097152 * h2 + h1` as 14 hex digits (`version.ts:47-48`).

### JSON canonicalisation

- Version hashing depends on canonical JSON. TS uses `stableStringify` from `graph/editing.ts`; Rust uses `sorted` then `serde_json` (`library.rs:471-481`). Number formatting differs (serde_json writes `1.0`, JS writes `1`). Pick one canonical form and test it with a shared fixture.

### Persistence

- Asset `file` names and `ASSET_FOLDERS` paths match (`assets.ts:9-12`, `asset.rs:14-19`). Good.
- Screen persistence: add `layout` to the Rust project schema (or keep `extra` but typed) so TS and Rust share the field name.

### Test fixtures to port

- `packages/core/src/layout/layout.test.ts` (214 lines), `catalog/add-menu.test.ts` (385), `screen/screen.test.ts` (213), `assets/assets.test.ts` (168), `assets/bundle.test.ts` (185), `library/library.test.ts`, `library/vector.test.ts`, `library/voronoi.test.ts`. Rust counterparts exist in `shader-graph/src/tests/{layout,library,assets,builders}.rs` and `screen/src/tests.rs`, but they were not diffed here.
