# shader-graph agent notes

Headless shader graph: document model, type inference, CPU evaluation and WGSL codegen. No GPU or UI.

## Modules

The ones whose names don't say enough:

- `src/lib.rs`: declares all modules; re-exports `ShaderProgram`, `UniformBlock/Field/Scalar/Value` from codegen.
- `src/graph/`: document model. `document.rs` (serde file format: `GraphProject`, `GraphDocument`, `GraphNode`, ids, `ROOT_ID`), `model.rs` (`GraphModel` = project + selection/group view + history + rules), `model_*.rs` (edit rules by area: groups, zones, textures, assets, custom WGSL, frames, interface, preview, edits), `validate.rs`, `hydrate.rs` (fills defaults on load), `history.rs` (undo), `frames.rs`, `settings.rs` (render settings), `limits.rs` (caps on what a file may request), `import_groups.rs` (group bundles).
- `src/types/`: `values.rs` (WGSL scalar/vector types), `descriptors.rs` (`NodeDescriptor`, socket defs, `TypeFamily`, widgets), `node_data.rs` (`NodeData`, `InputValue`), `resolver.rs` (`TypeResolver`: type inference over links, forced types, type variables).
- `src/nodes/`: node registry. `mod.rs` (`REGISTRY`, `registered`, `resolve_descriptor`, `DYNAMIC_NODE_TYPES`), `standard.rs` (fixed-socket math/vector/logic/converter nodes), `builders.rs` (shared descriptor shapes), `dynamic.rs` (sockets depend on node/document), `cpu.rs` (CPU implementations), `texture.rs`, `media.rs`, `render_texture.rs`, `color_ramp.rs`, `curve.rs`, `custom.rs`, `compute.rs` (Invocation, Workgroup Share and Read), `dev.rs`.
- `src/codegen/`: WGSL generation. `generate.rs` (`ShaderOptions`, `generate_render_plan`/`generate_program`, function/loop emission), `plan.rs` (`RenderPlan`: passes in order; `generate_render_plan_reusing` reuses an earlier plan's pass shaders whose recorded reads (`PassReads`) are unchanged, and refuses a pass that samples a texture it writes), `program.rs` (`PassProgram` = `ShaderProgram` for render passes or `ComputeProgram` for compute passes; uniform block layout and the bindings both share), `player.rs` (`to_player_plan`: the plan as `player-plan` describes it, a compute pass's dispatch and storage textures included), `glsl.rs` (`translate`: a program's GLSL ES 3.00 for WebGL2, from naga's `glsl-out`), `target.rs` (what a shader draws: socket value, simulation state, render-texture items; `ComputeZoneTarget`, a compute zone's dispatch: its items, workgroup and texels, whose program calls the zone's `frag` once per invocation and stores each item's texel).
- `src/passes/`: textures and passes a frame needs. `analysis.rs`, `textures.rs` (formats, sizes), `sources.rs` (resolves texture sockets to images, and the values each group instance's settings come to: `TextureSources::constants_of`, which every compile, analysis and plan reads, so an enum on a variant that `falls_back_to` another acts as it where an input the variant wants per frame varies per pixel), `simulation.rs` (zone state between frames), `item_size.rs`.
- `src/frame/`: frame-tier values computed on the CPU once per frame (`analysis.rs`, `program.rs`, which builds the program). The block tier (audio, `docs/plans/cpu-tier.md`): `block.rs` lowers the block-rate nodes, `block_rate.rs` gives each node's rate, `block_track.rs` runs the tier over a whole file and reads it back per frame (`hold`, `array_at`) and as bytes for the worker. `lower.rs` lowers a frame program to a `frame_ir::Program`, which `frame-ir` runs for frames (a batch of one) and blocks alike; `tests/frame_compiled.rs` checks the lowered programs against the digests in `tests/frame_values/` (regenerate with `UPDATE_FRAME_VALUES=1`). `reuse.rs` keeps a plan's compiled frame values (and frame value analysis) for the next plan, which starts its program with the earlier steps and reuses the values of nodes no edit reached, found from document revisions; `tests/plan_reuse.rs` checks reusing plans against fresh ones.
- `src/codegen/glsl.rs`: naga parses and validates a program's WGSL, then `glsl-out` writes both stages as `Embedded { version: 300, is_webgl: true }`. The result is kept on the program (`ShaderProgram::glsl`), so a reused pass keeps it; a failure is that program's error, not the plan's. It reports the GLSL names the runtime binds: each uniform block's interface name by binding, and each combined sampler with its texture and sampler bindings (from naga's `ReflectionInfo`).
- `src/compatibility.rs`: which targets (`webgl2`, `component`) a project can run on, and the nodes keeping it from each (`Incompatibility`, `Requirement`, `NodePath`). `of_plan` reads the render plan's passes: their `source_node`, `custom_nodes`, `dev_nodes` and program code, which Custom WGSL built-ins are parsed from with naga. `GraphModel::compatibility` is cached per plan; `tests/compatibility.rs` runs `fixtures/compatibility` and the GPU fixtures.
- `src/graph/model_diagnostics.rs`: the `diagnostics` query: loader issues, link socket and type checks per document, zone and type-variable problems, codegen, naga (WGSL and GLSL) and per-renderer compatibility, with each problem's document path. Codes are kebab-case and stable.
- `src/graph/group_text.rs`: group text printing, for groups (`group_as_text`) and documents (`arrange_document` and `document_as_text`, the `documentAsText` query). Handles and names are settled there; goldens in `fixtures/text-view/`, regenerated with `UPDATE_TEXT_VIEW=1 cargo nextest run --workspace --test document_text`.
- `src/zones.rs`: geometry-nodes-style zones (repeat, simulation, pass repeat, compute); output node owns `data.items`, input node points at it via `data.paired_output`. A compute zone's Compute Input has a `from` input that only nests the zone (into a Repeat Passes zone, say); its output holds the settings `workgroupSize`, `texelsPerWorkgroup` and `domain` (the item the dispatch covers, the first by default); `set_compute_setting` refuses what the dispatch can't run.
- `src/compute.rs`: workgroup uniformity for compute zones. `check_workgroups` (called by `zones::analyze_zones_checked`, so memoised with the zone analysis) finds the values that vary between a dispatch's invocations, invalidates a repeat count that varies around a Workgroup Share, and records the Workgroup Reads that load with `workgroupUniformLoad` in `ZoneAnalysis::uniform_reads`.
- `src/enums.rs`: enums on group inputs; Match and Width Switch branch on them at compile time.
- `src/evaluate.rs`: CPU evaluation of a graph (`evaluate`, `evaluate_with`, `GraphModel::cpu_evaluate_pixels`) for nodes with a `cpu` fn, and the textures it reads. `evaluate/compile.rs` compiles what one output reads into a program (`evaluate/program.rs`): a `frame_ir::pixel` program, groups inlined, repeat zones as loops, constants folded, run over a batch of pixels. What the engine can't compute itself (texture reads, `cpu` fns, errors) is a `HostStep` it asks for per pixel. A compute zone with workgroup memory runs a workgroup as its batch: a step runs for every invocation before the next one does, so a Workgroup Share's values are there for the reads after it.
- `src/library.rs`: standard library groups, embedded from `src/library/*.json` via `include_str!` (`SOURCES`, id and text per file), loaded lazily (`LIBRARY`); a broken file is logged and leaves the library empty.
- `src/library/*.json`: group definitions, one file per group, generated by the `stdlib` crate from its group text sources. `library::version_of`/`make_ref` give versions and refs.
- Library versions: only the latest version of each library entry is stored until Beta; from Beta on, changed library entries keep their previous versions (`OLDER_SOURCES`) so saved projects load them. A ref to an older version of a known entry gets the latest definition and is reported as outdated; an unknown id resolves to nothing.
- `src/catalog.rs`: add-menu entries (nodes, groups, zones, links) and search.
- `src/assets/`: project asset metadata (`asset.rs`), bundles beside project JSON (`bundle.rs`), import description (`import.rs`).
- `src/layout/`: auto-layout via ELK. `compute.rs` (`compute_layout`), `elk.rs` (the only call into `elk-layout`), `geometry.rs` (node sizes and handle offsets; `estimate_node_geometry` is the fallback when a front end can't measure a node), `branches.rs` (splits branching outputs at reroutes). `GraphModel::layout_definitions` lists the documents a project layout arranges; `path_to_definition` gives the group path that shows a document.
- `src/color/`, `src/curve.rs`, `src/ramp.rs`: thin wrappers over `graph-math` plus widget descriptions.
- `src/testing.rs` (cfg(test)): `TestGraph` builder and `validate_wgsl` (naga).
- `src/tests/` (cfg(test)): unit tests, one file per area.

## Data flow

- Load: JSON -> `graph::GraphProject` (hydrated, validated). Edits go through `GraphModel` methods, which keep invariants and push history.
- Types: `TypeResolver::resolve(...)` over the project -> per-node input/output types (cached).
- Descriptors: `nodes::resolve_descriptor(node, project)` gives the `NodeDescriptor` for any node, including group, zone, Match, Custom WGSL and Render Texture nodes, which are built from their node/document rather than registered.
- Codegen: `GraphModel::render_plan` keeps the last few plans (undo and redo find theirs) and makes a new one from the latest. `codegen::generate_program(project, resolver, &ShaderOptions)` -> `Program { program, uniforms, line_map, plan }`. `plan` is the pass list; the last pass draws the frame. `line_map` maps node ids to lines of the generated code.
- CPU: `evaluate(model, node, handle)` compiles a program from each descriptor's `kernel`, or else its `cpu` fn.

## Invariants and gotchas

- `nodes::REGISTRY` order is the add-menu order. Registration is by `type_id`; descriptor `kernel` falls back to `cpu::standard_kernel(type_id)`, and `cpu` to the kernel's, then `cpu::standard_cpu(type_id)`.
- `DYNAMIC_NODE_TYPES` must list every type `resolve_descriptor` matches specially; `is_known_node_type` uses it together with the registry.
- `resolve_descriptor` falls back to the `declare` descriptor for unknown types and `expect`s it exists; don't remove `declare`.
- Match is registered with `type_family = None` so the add menu doesn't offer one per type.
- Dev nodes are registered always but hidden from the add menu unless developer tools are on (`dev` flag).
- CPU results follow WGSL, computed in f64 and rounded to the output type: f32 rounds, float to integer conversions saturate (NaN gives 0), integer arithmetic wraps, `round` ties to even (per the `cpu` field's doc and `nodes/cpu.rs`). Nodes that read pixels, textures or custom code have no `cpu`.
- Integers wrap like WGSL, never saturate; conversions read the source type (`to-uint(-1)` is 4294967295).
- Ordering: anything that reaches output (codegen, plans, uniforms, lists sent to the editor) iterates in insertion order (`IndexMap` or `Vec`), never `HashMap` order. `BTreeMap` only where the output is defined to be sorted.
- No recursion along chains of links, including texture and render-texture chains: graphs can hold thousands of links and WASM's stack is small. Walk them with explicit stacks or worklists.
- Ids come from an injectable source: sequential (`id1`, `id2`, ...) in tests and scenarios, random UUIDs in the app.
- No `unsafe`, and no `unwrap` on data from files or commands: return errors.
- History holds one step per command; a drag folds into one step between a begin and an end gesture. Cameras and selection are not in history.
- Validation rejects dangling group refs and cross-definition node ids, guards reroute depth, and requires unique custom socket names, unique "Group N" labels and valid render texture formats.
- `ShaderOptions::uniform_scopes` decides which unlinked input values are read from uniforms instead of written as literals; `interface_only` narrows that to the root's group inputs (the props), which is what an export plans; `hoist_frame_values` reads the root's frame values from a block the runtime writes once a frame. `ShaderOptions::glsl` asks every program of the plan for its GLSL; `plan_context` keys the plan cache on it.
- Mip levels: GLSL ES 3.00 has no `textureNumLevels`, and naga 30 rejects the query for it outright. Codegen reads a texture's level count from a u32 frame field, `<texture>_levels` (`texture_levels_field`), which the runtime writes per draw from the bound texture's `mipLevelCount`. Only textures whose levels are read get the field (`TextureBinding::levels`, `ProgramTexture::levels` on the wire). Custom WGSL still calls `textureNumLevels` and is listed as a WebGL2 incompatibility.
- Samplers: GLSL allows one sampler per combined `sampler2D`, and naga rejects a texture read with two. A texture sampled with several filters or addresses in one pass gets one binding per sampler (`ShaderState::sampled_texture`, `TextureBinding::sampler`); the runtime binds the same texture to each. Reads that take a sampler of their own are the only ones that need one; `textureLoad` reads use the base binding.
- Coordinates: naga flips `gl_Position` in a vertex shader but not `@builtin(position)` in a fragment, so a fragment's `position` is GL's bottom-left origin. Anything reading it against WGSL's top-left texels must account for that (the WebGL2 backend's concern).
- A compute zone has no pixel outside it: a pixel value linked in from outside is an invalid link.
- WGSL's uniformity analysis is the referee for workgroup control flow (`src/compute.rs`): naga doesn't run it, so check a new case in Chrome (`getCompilationInfo`), and never accept what Chrome rejects.
- Zone item handle ids are shared between the input and output nodes of a zone.
- Layout: ELK is pinned exactly (`elk-layout = "=0.12.2"`) because placement changes between releases. `serde_json` has `float_roundtrip` so saved floats round-trip exactly.
- Gestures: `edit_gesture(first, ..)` steps after the first only mark the gesture pending; `end_gesture()` (also run by `edit`, `batched`, `undo`, `redo`, `saved_marker` and a new gesture) takes the one snapshot. `saved_marker()`/`mark_saved_as()` let a save mark the project as it was when the save began.
- Format: serde names (`camelCase`, `tag = "kind"`) define the saved file. Changing them breaks existing projects; `hydrate.rs` fills defaults for fields missing from older files.
- `limits.rs` caps what a file can ask for; keep new expensive features under those caps.
- Node ids, edge ids and definitions are UUID v4 (`document::new_id`).

## Adding a common thing

- New node type with fixed sockets: a builder/descriptor in `src/nodes/standard.rs` (or a new file), register it in `REGISTRY` in `src/nodes/mod.rs`; give it a CPU meaning in `src/nodes/cpu.rs`, as a `Kernel` (arithmetic the compiled evaluator runs without allocating) where it is one, else a `cpu` fn; the WGSL emitter is the descriptor's `wgsl` field. The catalog picks it up from the registry.
- Node whose sockets depend on the document: add a builder in `src/nodes/dynamic.rs`, a match arm in `resolve_descriptor`, and its type in `DYNAMIC_NODE_TYPES`.
- New library group: write its `.wgn` source in the `stdlib` crate (see its `AGENTS.md`) and run `cargo run -p stdlib`, which generates `src/library/<id>.json`, lists it in `SOURCES` in `src/library.rs` and rewrites the refs of groups nesting a rebuilt one. The library's JSON files are generated: don't edit them. Version ids hash the definition, and definitions embed their dependencies' refs, so changing one group changes the refs of every group that nests it.
- New edit operation: a method on `GraphModel` in the matching `src/graph/model_*.rs`, with history recorded like its neighbours.

## Tests

- Unit tests: `cargo nextest run -p shader-graph --lib` (includes `src/tests/*` and per-module `tests.rs`, e.g. `src/color/tests.rs`, `src/nodes/color_ramp/tests.rs`).
- Generated WGSL is validated with naga via `testing::validate_wgsl`; `src/tests/nodes.rs` iterates `registered_nodes()`, so every registered node must generate valid WGSL for every input type.
- GLSL: `src/tests/glsl.rs` translates every pass of every GPU fixture and checks the uniform blocks: `check_layout` computes each member's std140 offset from naga's IR and compares it with `program.rs`'s block, field by field. `src/tests/nodes.rs` runs the same check on every registered node and input type.
- `tests/plans/*.json` are the recorded plan structures; regenerate them after a plan change with `UPDATE_PLANS=1 cargo nextest run --workspace --test plans update_recorded_plans`.
- Shared fixtures in `/fixtures` run as integration tests: `tests/scenarios.rs` (`fixtures/scenarios`), `tests/nodes.rs` (the case tables of `fixtures/nodes` on the CPU evaluator), `tests/projects.rs` (every project in `fixtures/` loads, validates and round-trips). GPU fixtures run in the browser page at `/gpu-tests`.
- Test helper for graphs: `testing::TestGraph` (`new`, `add`, `set`, `output()`, and generation helpers).

## Dependencies

- Depends on (`Cargo.toml` has them all): `frame-ir` and `player-plan` for the plans it hands the player, `naga` for reading WGSL and writing WebGL2's GLSL, the `oxc_*` crates for printing exported modules (`src/export/`), and `elk-layout` for placing nodes.
